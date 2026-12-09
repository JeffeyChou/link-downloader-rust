# 媒体网站实测与 link-downloader 2.7 对照

> **这是专用适配器接入前的历史基线，不是当前支持状态。**
> 同日后续原生验收已完成抖音匿名视频、小红书视频/图片、授权视频号视频的真实下载。
> 账号隔离、站点错误分类、能力矩阵和 schema 约束也已有修补。
> 最新边界见 [sites.md](sites.md)，数值与哈希见
> [native-site-results.json](native-site-results.json)。仍不宣称全站对齐。

## 首轮结论（历史）

**当前 Rust 版还不能替代 link-downloader 2.7 的媒体网站覆盖。**
本轮确认 YouTube 和 Bilibili 各一个公开视频能完整下载、合并并校验。
抖音有效样本在解析阶段失败。小红书旧视频样本解析失败，但没有拿到可确认有效的新鲜图文分享链接，不能据此宣称该站所有视频都失败。
视频号分享路由不被当前解析器支持，本地旧 vdl 的专用接入没有进入 Rust 版。

“通过 yt-dlp 提取元数据”不等于继承 link-downloader 的自定义站点解析、登录、图文、列表和 CDN 选择逻辑。
下表的原版列是 **v2.7 源码/文档对照，不是同机运行原版后的成功率或速度**。

## 条件与证据

- 时间：2026-12-09，首轮 03:57 UTC，媒体站点专项 04:11 UTC。
- 环境：macOS 26.7.3 arm64，release；core 基线 `db206166311f6878575d181d0cb5be5ae380fada`。
- 可执行文件 SHA-256：`99098b693fe11519b69c3c8e6d16c79d4bad1a4cf228e6d38ad7e5907084c233`。
- yt-dlp `2026.12.06`，ffmpeg `8.1.1`，没有安装或自动更新工具。
- 匿名访问，没有读取/导入旧账户、浏览器 cookies 或元宝会话；原仓库没有改动。
- 单次下载 `small`（≤480p），请求 8 连接，最多 64 MiB 输入预算；没有静默改用别的格式。
- Obscura 用于发现/核对页面；下载由本机 Rust CLI 完成。浏览器与本机出口可能不同。
- 原始结果、私人状态库和文件均留在被 Git 忽略的 `work/`。本文只记录公开来源与脱敏摘要。
- 单样本、单轮测量，未控制缓存冷热、网络出口、CDN 和线路。**不代表全站成功率，也不能与原版 README 的测速直接比较。**

## 网站结果

| 网站 / 功能 | 样本与浏览器证据 | Rust 实测 | 下载阶段有效速度 | 原版实现对照 |
|---|---|---|---|---|
| YouTube 公开视频 | `aqz-KE-bpKQ`，Obscura 确认 Big Buck Bunny 标题 | **完整成功**：480p VP9 + Opus，MKV，634.601 秒，48.93 MiB | **26.12 MiB/s**；下载阶段 1.873 秒；probe 1.446 秒；probe→完成 3.327 秒 | 2.7 有 yt-dlp、JS runtime 配套、登录与合集处理。此单样本不验证全部画质/登录/列表 |
| Bilibili 单视频 | Obscura 搜索找到 `BV1Ctad6VEg5`，详情页确认标题、作者 ToonVeres、约 8 分钟 | **完整成功**：480p H.264 + AAC，MP4，479.933 秒，33.04 MiB | **3.74 MiB/s**；下载阶段 8.842 秒；probe 3.830 秒；probe→完成 12.681 秒 | 2.7 另有扫码登录、会员画质、原生列表分页、备用 CDN/PCDN 选择。Rust 本轮没有这些能力的等价验收 |
| 抖音精选链接 | 旧 vdl 公开示例 `jingxuan?modal_id=7715349793358335251`；Obscura 渲染出“小Lin说 / 全球怎么同时陷入国债危机了？” | **解析失败**：`Unsupported URL`，1.377 秒 | 无下载，不记速度 | 2.7 的 `DouyinShareIE` 显式支持 `modal_id`、短链、视频、图文；Rust 未接入这个专用适配 |
| 抖音标准视频链接 | 上一条的同一作品 ID，改为 `/video/7715349793358335251`；不是第二个独立作品 | **解析失败**：`Fresh cookies (not necessarily logged in) are needed`，1.052 秒 | 无下载，不记速度 | 原版有独立移动页解析与网站会话管理。Rust 只有原生 yt-dlp 路径，不能据此称抖音已支持 |
| 小红书视频笔记 | yt-dlp 的公开旧测试 URL `6411cf99000000001300b6d9`；Obscura 访问失败，当前链接有效性/分享参数未确认 | **该请求失败**：`No video formats found`，2.849 秒；不是对全站的确定性判决 | 无下载，不记速度 | 2.7 有 `XiaoHongShuNoteIE`，处理短链、视频、图文、实况图和完整分享参数 |
| 小红书图文帖子 | 未拿到可核验的新鲜完整分享链接 | **本轮未完成真实图文验收**；代码也未实现网站笔记→图片/实况组的专用解析 | 不适用 | 原版有 `vd_gallery`、原图/备用图 URL、Live Photo 与下载组织；普通图片直链和 `collection.register` 不能冒充这个能力 |
| 微信视频号 | 旧 vdl 示例 `weixin.qq.com/sph/ADnxhdolX4`；Obscura 长链接只显示“视频号”空页，作品内容有效性未确认 | **当前路由解析失败**：`Unsupported URL` | 无下载，不记速度 | 审阅的上游 2.7 未见专用视频号接入；**本地旧 vdl 有**独立元宝会话→微信播放信息接口。不要把本地增量算成上游原有能力 |

速度定义：`最终文件字节数 / execute 墙钟时间 / 2^20`。
execute 包含来源复核、传输、同步、SHA-256、封装/合并和发布，**不是纯网络带宽**；
probe 时间单列，重复 execute 验证和本地解码测试不进入下载计时。
YouTube 输入合计 51,300,790 B，最终文件 51,302,905 B；B站输入 34,322,457 B，最终文件 34,640,451 B，封装会改变文件大小。

额外的事件轮询（100 ms 间隔）观察到 YouTube 输入阶段约 1.449 秒、B站约 7.921 秒。
它包含分轨调度、元数据和落盘开销，事件又没有原生时间戳，因此不把这个数称为精确传输时间或用于推算链路峰值。

## “真的下载到”的检查

两个成功站点均检查了：

1. task 状态为 `completed`，目标文件实际存在，大小与 artifact 一致。
2. 独立重算整个文件的 SHA-256，与 Rust artifact 一致。
3. ffprobe 读出音视频流、编码、分辨率和完整时长。
4. 用 ffmpeg 在开头、中间、尾部各解码 1 秒；六次检查 exit 0、stderr 为空。
5. 再次 execute 同一 plan，任务 ID、产物与 hash 不变，没有重复创建下载。

这证明本地文件与保存的结果一致并能抽样解码，**不等于对源站作品做密码学真实性认证，也不是逐帧完整解码检查**。

- YouTube：`3458857cf18eec97d40b2a5b8147854086aa3daa3e16a2699282a2b7903ed9bb`
- Bilibili：`27b76822b944059ecbecb4bd3afe415f2713aab1c052cff3b1f54b8261233d26`

## Agent 友好性：实测优点与缺口

### 实测通过

- 本轮正常/失败调用均能通过 Python SDK 读取 JSON，没有从人类终端输出猜状态。
- `probe → plan → execute` 可以只靠公共 ID 组合；两次站点成功均复用了同一个 plan/task。
  这里分步是为了测量，不代表普通调用必须分步，产品另有单次 `download`。
- 公开返回中未发现本次 YouTube/B站 CDN 主机、签名参数；来源和鉴权信息留在私有状态里。
  这是针对本次返回的检查，不是所有秘密形式的完整证明。
- 下载期间持续读取 events 没有失败；读取到末尾后，相同 cursor 的下一页为空。
- `connections=0/33`、`max_bytes=0`、未知参数均返回结构化 `INVALID_ARGUMENT`。
- 空 batch 返回 `SELECTION_REQUIRED: Empty selection is not all files`，不会误下整个集合。

### 还不够友好

1. **不同站点故障都压成 `EXTRACTOR_FAILED`。** 抖音“不支持路由”、抖音“需要新 cookies”、小红书“没有格式”、视频号“不支持”共用一个 code。
   agent 必须解释 stderr 文本，不能仅凭稳定字段决定登录、换链接、停止或重试。
2. **缺少可用的账号恢复接口。** 提示 fresh cookies 后，没有受域约束的账户引用/导入流程。
   直接把 Cookie 塞到 extractor headers 又会被安全策略拒绝，不能把它推荐为恢复办法。
3. **capabilities 不是逐站能力矩阵。** “有 media extractor”无法说明某站支持视频、图文、短链还是登录后的私密列表。
4. **JSON Schema 与实际约束有差异。** `api describe` 中 connections minimum 为 0、无 maximum，max_bytes 也允许 0；实际分别要求 1..32 和 >0。
5. **没有原生时间/速率指标。** progress 有持久字节，events 有 cursor，但 agent 要自行计时，无法直接读取速率和每阶段耗时。
6. **通用集合有真实回环缺陷。** 辅助样本 samplelib 音频页能列出集合，expand 首项又回到同页集合。
   `media.rs` 在 entry 中优先选 `webpage_url`，而不是区分“父页面”和“子资源”。不能让 agent 无限重复 expand。

结论：**执行协议已有可用基础，媒体站点覆盖和失败后的恢复接口还没达到“把链接交给 agent 就能可靠完成”的水平。**

## 对齐原版的优先项

- P1：抖音分享文本/短链/modal_id/视频/图文的专用解析；不要只换成标准 URL 后宣布修好了。
- P1：受域约束的账户/会话机制，明确 `AUTH_REQUIRED`、`URL_UNSUPPORTED`、`NO_MEDIA`、`RATE_LIMITED` 等可恢复原因。
- P1：小红书完整分享链接、图文/实况/视频的统一内容组；需要新鲜有效样本做匿名和授权登录两组验收。
- P1：视频号单独列为本地功能迁移缺口；需要合法会话后才能做真实成功验收，当前未读取旧会话。
- P2：B站列表/分页/失效项、登录画质、备用 CDN；继续做多样本，而不由单视频成功推断整个站点对齐。
- P2：修正集合回环、schema 约束和公共阶段耗时字段。

本轮没有修改站点解析核心或绕过验证；保留失败基线，避免把改代码前后的结果混成一次成功测试。

## 重现与本地记录

```sh
# 明确使用已有工具；脚本不会安装依赖，也不会加载旧账户。
DL_YTDLP="$PWD/.venv/bin/yt-dlp" python3 scripts/acceptance-public.py \
  --manifest tests/media-sites.json \
  --output work/media-sites-NEW --max-input-mib 128 --timeout 90
```

脚本拒绝已有输出目录，下载顺序执行；每项有输入上限，超时通过 SDK 请求检查点取消。
公开样本会失效，匿名权限/验证码/网络地区也会变化；无效链接不能用来证明整个站点不支持。

本轮记录：

- `work/public-acceptance-01/youtube.json`：YouTube 原始计时、元数据、artifact、调用与事件。
- `work/media-site-acceptance-01/`：B站、两种抖音路由、小红书旧视频、视频号的结果。
- `work/media-site-acceptance-01/agent-audit.json`：参数错误、幂等、脱敏检查、六次解码检查。
- `work/public-acceptance-hls-low/`：辅助 HLS 测试。480p 超过 64 MiB 上限后，新任务明确选最低的 184p，21.38 MiB 输入、完整输出通过；不是偷偷改变原任务画质。
- 一般文件格式测试留在 `work/public-acceptance-01/`，**不作为媒体网站覆盖证据**。

来源：

- [YouTube 样本](https://www.youtube.com/watch?v=aqz-KE-bpKQ)
- [Bilibili 样本](https://www.bilibili.com/video/BV1Ctad6VEg5/)
- [link-downloader v2.7.0 README](https://github.com/MoyerZhang-Claude/link-downloader/blob/v2.7.0/README.md)
- [v2.7.0 站点解析器](https://github.com/MoyerZhang-Claude/link-downloader/blob/v2.7.0/app/extractors.py)：DouyinShareIE、XiaoHongShuNoteIE、B站 CDN 补丁。
- [v2.7.0 B站列表](https://github.com/MoyerZhang-Claude/link-downloader/blob/v2.7.0/app/bili_lists.py)
- 对照版本提交：`fb5fca2980622fa8afbbbd8cd6a38bf08c76b6fa`。
- 本地增量来源：旧仓库 `vdl/vdl_app/channels.py:resolve_feed` 和 `vdl/README.md`，仅阅读源码，未加载会话。
