# Rust 原生核心：当前实现与重构边界

## 决定

这是独立的 Rust 仓库，从 downloader-cli 中提取自有 Rust 实现。旧 Go/Python 原型保留在原仓库，本仓库不包含、不调用它们。入口 `./dl` / `dl.cmd` 只执行 Rust 二进制。

- 一个 Rust 核心负责来源、策略、任务、断点、错误和产物。
- CLI、未来 Gopeed 扩展和外部 agent 消费相同公开接口。
- 程序是 tool，不是 agent；没有模型调用、聊天、推理循环或自主安装工具。
- `download(url)` 包含普通任务的完整业务流程。公开细粒度接口是给外部程序组合使用，不要求 agent 每次手工编排。
- yt-dlp 已作为可选独立元数据解析程序接入，不导入旧 Python 模块。这个选择不等于“整个生态没有 Python”；使用该兼容路径仍涉及 yt-dlp 自身的运行时。
- ffmpeg 保留为独立媒体处理组件；Gopeed 计划通过协议接入（尚未完成），不把旧 Go 核心嵌入 Rust。
- 当前支持原生 HTTP(S)、可选 yt-dlp 解析后的 HTTP 媒体轨道、有限未加密 HLS、ffmpeg 无损合并、显式合集和共享预算批次。媒体边界见 [`media.md`](media.md)，没有宣称站点功能已与 link-downloader 2.7 对齐。

## 目录与构建

```text
Cargo.toml / Cargo.lock        独立 Rust workspace 与锁定依赖
crates/dl-core/                 公共 Rust library、唯一状态库、原生 HTTP 传输
crates/dl-cli/                  clap CLI / JSON 消费接口，无独立业务状态
```

```sh
cargo build --locked -p dl-cli
./dl capabilities
# 优化构建；启动脚本优先使用 release，其次 debug
./scripts/build-dl.sh
```

本机验证工具链为 Rust 1.99.1。workspace 最低版本已提高至 1.89（锁定的 uuid 依赖要求 1.89），但尚未对该最低版本及所有目标平台做构建验证。首次 Cargo 构建会获取 Rust 依赖和编译 bundled SQLite。**执行原生 HTTP 下载不需要 Go、Python、yt-dlp 或 ffmpeg。**

## 当前可运行的工具

```sh
./dl probe 'https://example.org/archive.zip'
./dl get 'https://example.org/archive.zip' -o ./downloads --connections 8
./dl get 'https://example.org/unknown-size' --allow-unknown --max-bytes 104857600
./dl download-probe PROBE_ID -o ./downloads
./dl tasks
./dl task TASK_ID
./dl resume TASK_ID
./dl api describe
```

日常命令 `dl URL`、`dl get`、`dl resume`、`dl tasks`、`dl doctor` 默认输出人类可读文本（进度在 stderr，保存路径在 stdout），加 `--json` 则输出 JSON 信封；其余命令始终输出 JSON。CLI 参数语法错误由 clap 在 stderr 报告并退出 2；有效 API 请求的业务错误遵循下方错误结构。

成功信封：`{schema_version:"1",status:"ok"|"completed",data:...}`。任务入队和元数据解析不是下载完成。

错误信封：`{schema_version:"1",status:"failed"|"blocked",error:{code,stage,message,cause_chain,attempts,task_id,probe_id,docs_refs}}`。

业务退出码：0 成功，3 需要决策/能力尚未接通，1 失败，130 取消。

### 给外部 agent 和自建工具的通用入口

```sh
./dl api call download --input request.json
# 或通过 stdin
printf '%s' '{"url":"https://example.org/file.zip","output":"./downloads"}' \
  | ./dl api call download --input -
```

基础接口如下；完整的计划、批次、预览、恢复和工作区接口见 `dl api describe` 与 [`api.md`](api.md)：

| 操作 | 输入 | 含义 |
| --- | --- | --- |
| download | url 或 source；可选 output、max_bytes、connections、allow_unknown | 原生探测、策略检查、多连接传输、检查点、SHA-256、发布成品 |
| probe | url 或 source | 探测并保存来源，只返回公共元数据和 ID |
| download_probe | id；同样的下载配置 | 下载之前选中的 probe，重新验证来源 |
| resume | id | 恢复同一任务，保留已有可验证断点 |
| task / tasks | id / 空对象 | 读取持久化任务快照 |
| capabilities | 空对象 | 当前实现能力与未接通项 |

`source` 支持 `{url,name?,headers?}`。外部 agent 可以使用自己的网络工具或脚本解析站点，然后把得到的 HTTP 来源送给原生核心，不需要改 CLI 或增加某个特定站点专用命令：

```json
{
  "source": {
    "url": "https://example.org/download?id=123",
    "name": "chosen-file.zip",
    "headers": {"Referer":"https://example.org/"}
  },
  "output": "./downloads",
  "max_bytes": 1073741824,
  "connections": 8
}
```

URL/认证头只存在私有 SQLite 中，不包含在公共 probe/task 结果里。Header 中的 Host、Range、If-Range、Content-Length、Accept-Encoding 由传输层控制，不允许外部覆盖。网络错误去除请求 URL，日志不要额外打印完整输入。默认不自动生成 Referer，避免签名 URL 经重定向泄露。带 Cookie、Authorization、Referer 或自定义非公共 header 的来源只允许同 origin 重定向；跨 origin 返回 REDIRECT_REJECTED，不把凭据复制给新主机。公共请求仍可跨 origin 重定向，但拒绝 HTTPS 降级和目标 URL 内嵌账号。

Rust library 直接公开 `Engine::download/probe/download_probe/resume/task/tasks`，与 CLI 使用同一实现。这里只是可调用的工具接口，没有所谓“内置 agent 组合”。其它语言可使用 JSON 接口；已提供 Python 薄 SDK 和独立工作区生成，不复制业务实现。

## 原生传输和状态语义

- 默认最大文件内容 1 GiB，连接数 8（允许 1..32）。普通 download 调用生成一个最终文件；显式 batch 接口处理选中的多个文件，不暗中遍历合集/目录。
- 使用 Range GET 探测；只有合法的 206 / Content-Range 才启用并发，不信任单独的 Accept-Ranges。
- 已知长度按互不重叠的区间并行传输。目前是静态分区，尚未实现动态拆分和慢连接接管，不宣称性能已达到 Gopeed/PanDL 水平。
- 每段使用独立文件句柄和有界网络块；不在内存中保存整个下载文件。
- 检查点先 sync 文件，再写 SQLite。即使暂存文件预分配为完整长度，也只按段记录的 durable done 判断完成。
- 支持 strong ETag 或 Last-Modified 的来源可断点续传；来源变更或 Range 返回不匹配时拒绝追加，避免混合不同资源。
- 仅在零进度、已知总长度、单段覆盖整文件时兼容 Range 请求得到 200，验证器和长度仍须匹配。绝不把 200 追加到已有字节，或用于并发子区间。新执行/零进度重试可容忍探测时 Range 能力变化；有持久字节的恢复、显式换源仍严格检查。
- 无验证器或不支持 Range 的来源恢复时从头读取，不假装能安全按字节续传。缺失或缩短的暂存文件不会被当作完整结果。
- 网络错误/提前 EOF 在可验证 Range 路径内最多三次尝试；每次只接续已保存字节。429 不盲目重试；自动 Retry-After 调度尚未接入。
- Ctrl+C 或 Unix SIGTERM 会取消并等待分段保存检查点。新进程可用 task ID 恢复。硬崩溃后数据库里的 downloading 是快照，不代表当前仍有后台进程。
- 成品使用同目录暂存文件 + 不覆盖已有目标的 hard-link 发布。文件系统需要支持本地 hard link；失败保留暂存与状态，不退回不安全覆盖。
- 本地流式计算 SHA-256，记录在 artifact 中；它用于后续本地变更检查，**不等于源站提供的真实性/完整性校验**。
- 文件已完成后重复 resume 会检查产物 hash，不重复网络下载。重复调用 download(url) 是新任务；若同名文件存在会阻止覆盖。直接 download 没有请求幂等键；显式 job.submit 支持 request_key 去重（见 jobs.md）。

预算限制的是本次文件的内容大小，不是包括 TLS、元数据和重试在内的总网络流量。未知长度流在写盘前检查每个网络块，超限块不写入；网络栈可能已收取这部分字节。媒体输入轨道共享一个预算，显式批次共享整批实际字节预算。ffmpeg 输出目前是完成后检查预算，因此中间磁盘占用可能更大；输出目标压缩体积策略尚未实现。

## 状态隔离与边界

默认数据目录：`$DL_HOME`，否则 `$LOCALAPPDATA/downloader-rust`、`$XDG_DATA_HOME/downloader-rust` 或 `$HOME/.local/share/downloader-rust`。用 `--data DIR` 指定专用目录，不要传入整个 home 或现有下载目录。

SQLite 是 Rust 核心唯一业务状态库，不再同时维护 Go/Python 两套队列。文件下载到用户输出目录，暂存名为 `.dl-TASK_ID.part`。

- 数据目录在 Unix 设为 0700，数据库及新产物为 0600。ffmpeg 在 0700 的任务暂存目录内输出，再检查权限并发布；Windows ACL 尚需发行前审查。
- OS 文件锁防止多个进程同时修改传输状态，退出后由 OS 释放；任务查询读取数据库快照。
- 不迁移、不覆盖旧 Go/Python 的账户、状态和下载文件。
- JSON 操作是本地用户级入口，不是对公网开放的服务器，也不是安全沙箱。网络目标和凭据使用仍由外部宿主的用户授权约束。
- 当前检查段范围、HTTP 验证器及最终本地 hash；没有源站 checksum 时，无法声称检测所有源站内容变化或此前部分文件的同长度篡改。

## 下一阶段（尚未实现）

1. 已接入有限 HLS 和显式 HTTP 签名源刷新；DASH、加密/字节范围/直播 HLS、整份 HLS 列表刷新及压缩策略待补。
2. 已接入核心预览缓存、显式批量选择与总预算；预览缓存回收待补。
3. 逐个移植常用站点、图文、B站列表、网盘、Telegram、BT 适配器；不直接调用旧 CLI。
4. 以公开协议实现 Gopeed 薄扩展，复用 GUI 勾选，不嵌入旧 Go 业务核心。
5. API 文档、生成式参数 schema、SDK 示例和工作区生成已接入（见 `api.md`）；可选持久队列和显式 worker 已接入（见 `jobs.md`）；可分页的持久事件日志已接入，推送事件流和 HTTP 服务待补。
6. 性能/断电/Windows/Linux 验证、源站校验、跨平台打包和许可审查。

## 验证

```sh
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

离线 HTTP fixtures 覆盖：真正并行 Range、普通单连接、空文件、取消与重开状态库续传、ETag 变化拒绝、错误 Content-Range、已知/未知大小预算、HTML 提示需提取器、公共输出不泄漏 URL/认证，以及完成后重复恢复和本地变更检测。这些 fixtures 不替代平台验收；视频站点的样本实测另见 [sites.md](sites.md) 和 [media-site-acceptance.md](media-site-acceptance.md)，真实网盘尚未验收。
