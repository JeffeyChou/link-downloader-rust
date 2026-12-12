# Native site adapters (experimental)

Douyin, Xiaohongshu/Rednote, WeChat Channels, X, Instagram and public Telegram posts have
Rust metadata routes.
They reuse the same probes, explicit collections, plans, native HTTP transfers,
budgets, media recipes and private SQLite state. No legacy vdl/pandl module is
called. These routes do not require yt-dlp; ffmpeg remains needed where the
existing media pipeline requires it.

**Live checks cover individual samples.** Douyin video, Xiaohongshu video/images, and an unencrypted
Channels video passed independent hash and decode checks. Live Photo, Douyin
galleries/music, private/paid content and broad account coverage are not qualified.
See the observations below and [sanitized results](native-site-results.json).
`capabilities.site_adapters` separates implemented media from verified samples.

## Telegram (public posts only)

`dl https://t.me/<channel>/<id>` (also `telegram.me`, `t.me/s/…`, and
`?single` for one album item) reads Telegram's anonymous web embed
(`t.me/<channel>/<id>?embed=1&mode=tme`). There is no login, MTProto or Bot API.

- One photo/video becomes an ordinary native HTTP download named
  `<channel>_<id>.<ext>`; size, validators and resume come from the CDN.
- Albums become an explicit collection (`<channel>_<id>_<n>`). The CLI lists
  numbered items; `--files 0,2` downloads them as one budgeted batch.
  `?single` selects exactly that message of the album.
- Only HTTPS media on `telesco.pe` / `cdn-telegram.org` is accepted
  (`SITE_CHANGED` otherwise). Signed CDN URLs stay private.
- Not available without a login, reported as such: private chats/groups
  (`t.me/c/…` → `URL_UNSUPPORTED`), deleted/private posts (`CONTENT_UNAVAILABLE`),
  and media the web view does not publish — large videos, documents, audio
  (`NO_MEDIA`). CDN tokens expire; a stale unfinished task needs a fresh probe.

Live check (2026-12-09, release): @telegram post 459 (1920×1920 H.264/AAC video,
5.4 MiB), post 452 (JPEG), @durov album 373 (`?single` and `--files 0,2`, H.264
videos), plus a text-only post (`NO_MEDIA`), a missing post
(`CONTENT_UNAVAILABLE`) and a `t.me/c/` link (`URL_UNSUPPORTED`). Videos were
decoded fully with ffmpeg. Sample-level only, not Telegram-wide qualification.

## Routes and selection

- Douyin: v.douyin.com short links, video/note/slides paths, and `modal_id`.
  With no saved cookies, the anonymous mobile share-page bootstrap comes first,
  with at most three requests. A saved site-scoped session, including anonymous
  browser guest cookies, also enables the desktop modal-page JSON route. Its
  progressive formats use provider-declared dimensions/sizes; DASH and declared
  player decryption keys are excluded. Expired desktop guest cookies can fall
  back to the mobile path. Missing page data is `SITE_CHANGED`, not proof that
  login is required or the work was deleted. Mobile video candidates request at
  most 64 KiB each to inspect MP4 dimensions, including rotation; requested ratio
  names are not treated as measured dimensions. Original and unverified formats
  require an exact variant choice or `quality=original`.
- Xiaohongshu/Rednote: xhslink.com links and full explore/discovery/item or
  user/profile note routes. Keep complete share query parameters. A bare old
  note ID may not be accessible. Video streams, image galleries and available
  Live Photo videos are parsed from the selected note's state. No purported
  original-image URL is invented by rewriting its CDN.
- WeChat Channels: weixin.qq.com/sph links and channels.weixin.qq.com finder
  preview sph links. An independently authorized **Yuanbao** web session is
  required for its URL-parser API, then the Channels feed API. This does not
  use a chat/model endpoint or require desktop WeChat. Only permitted HTTPS
  finder.video.qq.com videos without a declared decode key are accepted.
  Image/encrypted/live feeds are not implemented.
- One supported-site URL can also be extracted from pasted share text. Multiple
  URLs are rejected. Old HTTP share links are upgraded before any credential
  request. Nonstandard metadata ports and HTTPS downgrades are rejected.

Galleries become collections, including separately selectable Live Photo motion
assets and, for Douyin, music where supplied. Use `expand`, then an explicit
batch selection. Empty selection is never all. Image names/extensions come from
available metadata, not an assertion of original image quality. Blank captions
fall back to work IDs; generated titles leave room for distinct indexes and
extensions. A CDN hostname containing `webpic` does not imply WebP encoding.
Known portrait resolution uses the shorter display dimension: 720×1280 is 720p.
Channels also uses bounded cookie-free MP4 prefix inspection for dimensions.

Native site `source.refresh` reuses the same provider resolver, then applies the
existing exact-variant/validator checks. Refresh still cannot replace an entire
HLS recipe. Failure leaves the active task's sources and checkpoints unchanged;
new immutable metadata records may remain after a failed check.

## Accounts: explicit, scoped and private

```sh
./dl account login wechat
./dl account status wechat
./dl account import wechat --input /private/path/cookies.json
./dl account clear wechat
```

For QR-enabled sites, run `dl login SITE` or `dl account login SITE`. X, Instagram and YouTube use browser sign-in.
Use `--browser` for a dedicated temporary Chromium profile and `--qr-file NEW.png`
to let another frontend present just the challenge image. Douyin, Xiaohongshu and
WeChat use a local Chromium installation to read the first-party login dialog.
Quark, Baidu, 123 cloud and Bilibili have direct QR sessions. JSON
`account.login` and Python `Client.account_login` return local operator commands.
The cloud guide describes provider details. [Cloud shares and login](cloud.md)

CLI `--input` accepts a cookie array (or `-` for stdin); JSON `account.import`
accepts `{ "site": "wechat", "cookies": [...] }`. Each cookie has `name`,
`value`, `domain`, optional `path` (default `/`), `secure` (default true),
`expires` (Unix seconds; absent/nonpositive means session), and `httpOnly`.
`api describe` includes its schema. Unknown fields are rejected; remove browser
export fields such as `sameSite`. Omit unnamed browser cookies; names must be
nonempty HTTP tokens. Printable quoted/JSON values are preserved, while semicolons
and controls remain rejected. Guest cookies can expire without any account login
having occurred. Do not paste real cookies into shell arguments,
chat, reports or fixtures. Protect the import file and remove it when no longer
needed; file removal is not a secure-erasure promise.

- Import atomically replaces that site's snapshot, at most 200 cookies.
- Douyin accepts douyin.com/iesdouyin.com domains; Xiaohongshu accepts
  xiaohongshu.com/rednote.com. WeChat accepts yuanbao.tencent.com and its
  subdomains, or exactly channels.weixin.qq.com. Broad `.qq.com` and
  `.tencent.com` imports are refused. A browser frontend may export cookies
  applicable to `https://yuanbao.tencent.com/` and explicitly narrow their domain
  to **host-only** `yuanbao.tencent.com` before import. Do not discard applicable
  parent-domain SSO cookies merely because their original scope is broader, and
  never import unrelated browser cookies or broaden their scope.
- Metadata requests additionally require an exact provider-host allowlist,
  HTTPS and default port. Cookie paths, host-only scope and expiration apply.
- No account cookies are copied into media/CDN Sources or preview headers.
  Caller-supplied site headers are rejected; use the account API instead.
- Token-bearing POSTs never follow redirects. Bodies and response pages are
  bounded, requests have finite timeouts and cancellation.
- Status reports counts and `authentication: not_checked`, never values.
  Stored/unexpired cookies do not prove a valid remote login. Use `dl account check SITE` for supported providers. Server cookie
  updates are ephemeral to a probe and do not silently replace the saved
  snapshot.
- Clear is logical local removal, not secure SQLite/WAL erasure or remote logout.
  Active probes may retain their in-memory jar. Existing signed download recipes
  remain unchanged. Revoke the remote session through the provider when needed.

## Recoverable failures

`AUTH_REQUIRED` means an explicit authentication condition, including a login
redirect or no Yuanbao session. `SITE_CHALLENGE` means access was denied without
proof that login fixes it. `RATE_LIMITED` means stop and retry later.
`URL_UNSUPPORTED`, `NOTE_UNAVAILABLE`, `CONTENT_UNAVAILABLE` and `NO_MEDIA`
distinguish route/content issues. `SITE_CHANGED` means expected protocol data
was absent or malformed. `COOKIE_SCOPE` refuses a credential boundary violation.
These errors never include raw response bodies, cookie values or playback tokens.

## Live observations, 2026-12-09 (macOS arm64)

Private input URLs, cookies, raw pages, state and artifacts stay under ignored
`work/site-adapter-check/` (directory mode 0700). No old repository account was
read or migrated. Chrome/Playwright were already installed; no tool was installed
automatically. The browser only supplied explicitly authorized sessions/links;
Rust resolved metadata and downloaded bytes. Yuanbao conversations were not read.

| Sample | Session and selection | Verified artifact |
| --- | --- | --- |
| Douyin work `7715349793358335251`, mobile | New state, zero imported cookies before/after; balanced, 192 MiB cap | 159,299,022 B, 1024×576 H.264 + AAC, 1328.319 s |
| Same Douyin work, desktop | Fresh anonymous browser guest cookies, no account login; balanced, 192 MiB cap | 199,797,473 B, 1920×1080 H.264 + AAC, 1328.318 s |
| Xiaohongshu video | Authorized fresh session and current token-bearing note URL; 32 MiB cap | 1,152,616 B, 592×1288 H.264 + AAC, 42.005 s |
| Xiaohongshu image note | Explicit one-image selection | 49,163 B, 1080×1440 JPEG |
| Another Xiaohongshu gallery | Explicitly select three of nine entries; 16 MiB combined cap | Three 1080×1528 JPEGs, 497,744 B total |
| Channels `ADnxhdolX4` | Authorized fresh Yuanbao QR session; explicit H.264 and separately default-balanced download | 1,282,702 B, 720×1280 H.264 + AAC, 9.634 s; same SHA-256 in both flows |

Each listed video passed full-file independent SHA-256/size comparison, ffprobe,
and one-second decode checks at the beginning, middle and end. Images passed
full-file hashes and single-frame decoding. Frozen plans/batches were executed
again without creating different artifacts. The Channels one-call balanced
result matched the independently decoded explicit-format artifact.

Earlier failures remain useful context, but are not the current outcome:

- Initially Douyin share pages lacked `videoInfoRes`; a public item API returned
  `11110 / encrypt_data_miss`. A later fresh zero-cookie native run exposed the
  mobile data and completed. The earlier intermittent absence is not fully
  explained, and was never evidence of deletion or mandatory login. Desktop
  modal SSR is now also qualified with fresh anonymous guest cookies; stale
  guest cookies did not expose the same metadata. The canonical desktop page's
  data script did not contain the same selected-work record as the modal page.
- The first 18 Rednote discovery links **lacked share query tokens**. The earlier
  description of them as complete links was incorrect. Success used current
  full token-bearing links with the authorized session. This does not establish
  whether those same complete links also work anonymously. Exact empty
  `new Map([])` state literals are normalized without executing JavaScript.
- The first Yuanbao import dropped applicable parent-domain SSO cookies and got
  HTTP 401. Host-only narrowing of applicable cookies fixed the import; native
  parse/feed/download then succeeded. Cookies never reached the media CDN.

A CDN may answer a fresh whole-file Range with 200. Acceptance is restricted to
zero progress, a single whole-file range, known total size and unchanged
validators/length. It never permits appending 200 to retained bytes or accepting
200 for a parallel subrange. A range-capability-only change is tolerated for
fresh execution/zero-progress retry, not retained-data resume or explicit source
replacement. Size and validators are still checked before transfer.

Timings and hashes are in `native-site-results.json`. Execute time includes core
verification/publication and is not wire time; artifact bytes divided by execute
time is effective throughput, not bandwidth. Browser setup and probe timings
are not folded into execute. These single-host samples do not establish source
authenticity, site-wide parity, Windows/Linux/MSRV or remote-CI qualification.


## X 和 Instagram

Rust 只解析用户指定帖子的媒体。X 优先使用公开嵌入数据；Instagram 优先使用包含完整帖子的公开 embed context，并支持授权后的媒体信息接口。图片源限制在服务商的 HTTPS CDN，交付请求不附带账号 Cookie。X 的可选元数据适配器使用 `gallery-dl` 或 `DL_GALLERY_DL` 指定的可执行文件，仅输出有界的媒体 URL，不承担传输。Instagram、X、YouTube 可使用独立网页登录，B 站继续使用直接扫码。Gopeed 的登录交互见 [Gopeed 指南](gopeed.md)。
