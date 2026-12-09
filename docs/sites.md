# Native site adapters (experimental)

Douyin, Xiaohongshu/Rednote and WeChat Channels now have Rust metadata routes.
They reuse the same probes, explicit collections, plans, native HTTP transfers,
budgets, media recipes and private SQLite state. No legacy vdl/pandl module is
called. These routes do not require yt-dlp; ffmpeg remains needed where the
existing media pipeline requires it.

**Implementation is not live-site qualification. None of these three adapters
has yet passed a full real-site download with this revision.** See the dated
observations below. `capabilities.site_adapters` reports this explicitly.

## Routes and selection

- Douyin: v.douyin.com short links, video/note/slides paths, and `modal_id`.
  Anonymous mobile share-page bootstrap comes first. Missing page data is
  `SITE_CHANGED`, not proof that login is required or the work was deleted.
  A maximum of three bootstrap requests is made. Video candidates request at
  most 64 KiB each to inspect MP4 dimensions, including rotation; requested
  quality names are not treated as measured dimensions. Original and unverified
  native-site formats require an exact variant choice or `quality=original`.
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
available metadata, not an assertion of original image quality.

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

Sites are `douyin`, `xiaohongshu`, and `wechat`. The equivalent JSON operations
are `account.login`, `account.status`, `account.import`, `account.clear`.
Python exposes `Client.account_login/status/import/clear`.

`login` returns an official login URL and instructions. **It does not launch a
browser, retrieve a QR, poll a login, or claim authentication.** Open a fresh,
explicitly authorized browser, use the provider's login UI/QR, and import only
its cookies. QR assistance during development uses a separate browser frontend;
that frontend is not a shipped automatic login feature. No browser or tools
are installed automatically, and no existing profile/account is read.

CLI `--input` accepts a cookie array (or `-` for stdin); JSON `account.import`
accepts `{ "site": "wechat", "cookies": [...] }`. Each cookie has `name`,
`value`, `domain`, optional `path` (default `/`), `secure` (default true),
`expires` (Unix seconds; absent/nonpositive means session), and `httpOnly`.
`api describe` includes its schema. Unknown fields are rejected; remove browser
export fields such as `sameSite`. Do not paste real cookies into shell arguments,
chat, reports or fixtures. Protect the import file and remove it when no longer
needed; file removal is not a secure-erasure promise.

- Import atomically replaces that site's snapshot, at most 200 cookies.
- Douyin accepts douyin.com/iesdouyin.com domains; Xiaohongshu accepts
  xiaohongshu.com/rednote.com. WeChat accepts yuanbao.tencent.com and its
  subdomains, or exactly channels.weixin.qq.com. Broad `.qq.com` and
  `.tencent.com` imports are refused.
- Metadata requests additionally require an exact provider-host allowlist,
  HTTPS and default port. Cookie paths, host-only scope and expiration apply.
- No account cookies are copied into media/CDN Sources or preview headers.
  Caller-supplied site headers are rejected; use the account API instead.
- Token-bearing POSTs never follow redirects. Bodies and response pages are
  bounded, requests have finite timeouts and cancellation.
- Status reports counts and `authentication: not_checked`, never values.
  Stored/unexpired cookies do not prove a valid remote login. Server cookie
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

## Live observations, 2026-12-09 (macOS)

All initial attempts used fresh, anonymous state. Evidence stays under ignored
`work/site-adapter-check/`; it contains private share parameters and must not be
committed.

- Douyin's previously working modal work was routed natively, but three mobile
  share-page requests exposed loader data without `videoInfoRes`. The adapter
  returned `SITE_CHANGED`. A separate fresh installed-Chrome mobile context also
  showed “抱歉出错了 / 请尝试在抖音内观看”. A diagnostic public item API request
  returned status 11110 (`encrypt_data_miss`). This is **not a restored anonymous
  download**, nor evidence that all Douyin content requires an account. The
  current response/protocol gap remains open.
- A fresh installed-Chrome anonymous Xiaohongshu homepage redirected to Rednote
  and exposed 18 current note links. Three complete links were passed privately
  to the native resolver; all redirected to login and returned `AUTH_REQUIRED`.
  This is stronger evidence than the old expired cake URL, but no authenticated
  video/gallery download has yet been verified.
- Channels without a session returns `AUTH_REQUIRED` before any network request.
  A new isolated Yuanbao browser login was opened for user QR authorization.
  No prior saved account was imported. Authorized parse/feed/download testing
  remains pending the user's scan and session capture.

Offline parser, scope, quality and SDK tests do not replace these live gates.
