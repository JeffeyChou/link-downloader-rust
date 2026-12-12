# 网盘分享与扫码登录

`dl` 可以列出百度网盘、夸克、123 云盘和 MEGA 的分享目录，下载选中的文件。单文件分享可以直接传给 `dl`。夸克分享先选择文件；本人分享可以直接下载，下载需要转存的他人文件时会请求同意。目录、多文件分享可用 `dl tui --url URL` 浏览。

| 服务 | 下载方式 | 校验 |
| --- | --- | --- |
| 百度网盘 | 登录后解析分享下载地址。使用一个连接，有 Range 支持时每次最多请求 4 MiB | 有可识别的服务端校验值时检查 MD5 或 CRC32 |
| 夸克 | 本人分享使用原文件 ID 直接下载；需要转存的文件使用 `--allow-save` 明确同意 | 下载服务器提供 OSS CRC64 时检查 CRC64 |
| 123 云盘 | 优先使用分享直链。自己的文件走本人下载接口。分享者流量不足时，`--allow-save` 允许转存并使用本人下载流量 | 分享元数据的 Etag 为 MD5 时检查 MD5 |
| MEGA | 文件和文件夹分享使用链接中的密钥在本地解密。支持新旧链接格式 | 发布文件之前检查明文的 MEGA MAC |

所有成品记录 SHA-256，使用当前 Rust 下载任务的预算、断点和文件发布逻辑。恢复已有下载用 `dl resume TASK_ID`。签名地址过期时，原任务仍保留。可执行 `dl refresh TASK_ID` 重新解析原文件，再执行 `dl resume TASK_ID`。刷新夸克或 123 已转存文件时使用已有文件 ID；刷新始终禁止再次转存。新的来源必须通过原生引擎的资源身份和验证器检查。如果服务商更换了无法验证的地址或文件版本，需另建任务。

## 常用命令

```sh
./dl login baidu
./dl 'https://pan.baidu.com/s/SHARE_ID?pwd=CODE' -o ~/Downloads
./dl 'https://mega.nz/file/HANDLE#KEY' -o ~/Downloads

./dl pan list 'SHARE_URL' --password CODE
./dl pan list 'SHARE_URL' --parent DIRECTORY_ID --password CODE
./dl pan download 'SHARE_URL' --parent DIRECTORY_ID --file-id FILE_ID --password CODE -o ~/Downloads

./dl login quark
./dl pan download 'QUARK_SHARE_URL' --file-id FILE_ID --allow-save -o ~/Downloads
./dl tui --url 'SHARE_URL' -o ~/Downloads
```

`pan list` 返回的 `is_dir` 区分目录和文件。`--parent` 使用该目录的 `id`，百度的目录 ID 是服务端路径。根目录为 `0`。提取码可来自 URL、含单个链接的分享文案或 `--password`。脚本可通过 `dl api call pan.list` 的标准输入传递含提取码的请求。

夸克默认向自己的网盘根目录转存，`--destination ID` 指定其他目录。123 云盘在需要转存时，在目标目录中创建一个独立的 `dl-UUID` 文件夹。两者均保留云端副本供用户管理。下载结果包含 `task`、`cloud_copy_retained` 和 `cloud_file_id`。中断远程转存后，服务商可能继续处理已收到的请求。

目录树下载保留分享中的相对路径。可先预览，再使用同样的过滤条件下载。每次最多选择 200 个文件，`--max-bytes` 约束整批文件。夸克转存和 123 云盘配额回退仍需显式同意。`--plan-only` 返回可通过 `batch.execute` 恢复的冻结批次；该选项会解析直链，已授权时可能创建云端副本。

```sh
./dl pan folder 'SHARE_URL' --include '*.pdf' --exclude sample --dry-run
./dl pan folder 'SHARE_URL' --include '*.pdf' --exclude sample --max-bytes 2G -o ~/Downloads
```

## 登录与外部前端

```sh
./dl login quark                    # 终端二维码
./dl login wechat                   # 腾讯元宝的微信登录二维码
./dl account login xiaohongshu --browser
./dl login baidu --qr-file /private/path/new-qr.png
./dl account status baidu
./dl account clear baidu
```

夸克、百度、123 云盘和 B 站直接请求官方二维码。抖音、小红书和元宝通过安装在本机的 Chromium 系浏览器，在独立的临时配置中读取官方网页登录界面的二维码。用户只需在手机上扫码并确认。遇到验证码，或所在地区的登录页没有扫码选项时，使用 `dl login SITE --browser` 在独立窗口中完成登录。`--browser-path EXECUTABLE` 可以指定已安装的浏览器。

`--qr-file` 将二维码原子发布到一个新的 PNG 文件，适合前端显示。程序继续等待手机确认，退出时 stdout 返回 JSON。前端可以在进程结束时清理自己指定的图片，重新开始时使用新路径。登录轮询标识和凭据留在进程或私有状态库中。登录操作只读取此次启动的浏览器配置。`dl api call account.login` 返回 CLI 命令、官方登录地址和本地存储状态，便于调用方启动交互。B 站使用临时的站点 Cookie 文件供 yt-dlp 解析；123 云盘的令牌仅用于官方元数据接口。

## 队列与 API

`pan.download` 的请求包含 `share: {url, password?, parent?}`、`file_id`、可选的 `allow_save`、`destination` 和 `options`。`pan.resolve` 接受相同输入，返回已绑定下载源的 probe 和转存信息，可继续调用 `plan`、`execute` 或提交 `download_probe` 任务。

```sh
./dl pan download 'SHARE_URL' --file-id FILE_ID -o ~/Downloads --enqueue
./dl worker start
./dl worker status
./dl jobs list
./dl worker stop
```

队列持久化时已完成网盘解析，重试同一任务不重复发起转存。TUI 的队列页可取消或重试任务。单次 `pan download` 的预算适用于一个文件，TUI 多选分别创建任务。对普通多文件分享，也可以先展开选定的文件，再用 `batch.plan` / `batch.execute` 共享总预算。

## 常见错误

| 错误码 | 处理方法 |
| --- | --- |
| `AUTH_REQUIRED` | 对提示的服务执行 `dl login SITE`，再重试 |
| `QR_EXPIRED`、`QR_UNAVAILABLE`、`SITE_CHALLENGE` | 重新生成二维码，或在官方交互窗口完成登录。百度分享下载接口单独要求图形验证码时，当前版本会停止 |
| `PASSWORD_REQUIRED` | 检查分享提取码或 MEGA 链接中的解密密钥 |
| `SAVE_CONSENT_REQUIRED`、`TRAFFIC_QUOTA` | 查看是否愿意保留云端副本及使用自己的配额，再决定是否添加 `--allow-save` |
| `PAN_SAVE_TIMEOUT` | 在网盘目标目录中核对服务商实际完成的操作 |
| `INTEGRITY_ERROR`、`SOURCE_CHANGED` | 保留原任务和部分文件，核对源文件的大小、版本及校验信息 |

## 夸克多账号

```sh
./dl account list quark
./dl account check quark --account default
./dl login quark --account vip
./dl account use quark vip
./dl account use quark default
```

原先已保存的单一夸克会话会显示为 `default`。使用新别名扫码会新增账号；已有账号继续保持选中，直到执行 `account use`。别名由用户取名，`vip` 这个名字不会改变账号权益。`account check` 在夸克官方验证会话并刷新会员类型，例如 `EXP_SVIP` 是体验超级会员。其他站点仍使用各自的单会话存储。

Gopeed 默认使用 Rust 选中的账号；扩展设置的「夸克账号别名」可为新任务指定账号。已开始的文件以及后续刷新链接均绑定原账号。清除或用另一份无法确认同一身份的凭据替换原账号后，旧任务将提示重新解析。确定是本人分享时直接下载原文件，无需转存副本。切换账号不会自动搬移已有文件或提升带宽。

默认登录提示先显示站点、账号和两种登录方式。选择扫码后页面会解释如何用手机确认，并一直保留「改用浏览器登录」按钮。切换时会取消当前扫码轮询，再打开隔离的官方网页登录窗口。可以在扩展设置里预选「直接打开独立浏览器」。`DL_BROWSER` 可为本地服务指定 Chromium 系浏览器路径。
