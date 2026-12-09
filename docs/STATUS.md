# Implementation log

## Baseline

- `587b378`: independent Rust repository, copied only owned Rust code and portable docs/scripts.
- Original downloader-cli repository and its data were not moved or deleted.
- No remote configured; no credentials or artifacts committed.
- Baseline: 11 passing tests, native HTTP CLI smoke and clippy -D warnings.

## Media milestone

- Optional standalone yt-dlp metadata/collection adapter; no old worker imports.
- Quality selection, native HTTP child tasks, parent resume and stream-copy merge.
- Bounded subprocess output, cancellation/process groups, secret redaction and doctor.
- 18 deterministic tests pass. Real ffmpeg + ffprobe integration also passes.
- Actual yt-dlp 2026.12.6 executable tested against a local HTML video, through the
  CLI to the Rust downloader, with byte-for-byte artifact comparison. Installed
  only in ignored project .venv for development, not globally and not by the CLI.
- HLS/DASH transfer and signed-source refresh are still pending.

## Public API / workspace milestone

- Shared JSON dispatch in dl-core, generated Source/Options JSON schemas.
- Frozen plans with durable task binding and idempotent execute, source.register,
  generic SDK calls, and a no-overwrite workspace generator.
- Python SDK is optional caller-side code, not a downloader runtime dependency.
- 19 Rust tests and 3 SDK/CLI/workspace integration tests pass; clippy passes.
- Native metadata probing now retries transient network failures at most twice;
  deeper network causes are retained after URL/control-character redaction.
- Language-server checks in this session remain rooted in the original sibling
  repository for Rust; cargo/clippy are the authoritative new-repo checks. One
  Python dynamic-SDK-path import warning was dispositioned with a successful
  runtime import and workspace example execution as evidence.

## Preview / TUI / batch milestone

- Bounded PNG/JPEG/GIF/WebP previews with orientation handling and private cache.
- Ratatui single-session selection, explicit confirmation, cancellation and plain
  terminal fallback. Collections can be registered by arbitrary external resolvers.
- Shared actual-byte batch budgeting, durable progress, frozen task reuse and
  tightened caps when a previously started individual plan is adopted by a batch.
- Rust fixture coverage includes preview stream limits/cache, empty selection,
  known/unknown batch budgets and repeat execution. SDK/workspace tests still pass.
- Real POSIX PTY tests exercised preview → plan → download → exit in one alternate
  screen, plus NO_COLOR fallback. Cell diffs are reconstructed, not treated as
  contiguous stdout text. This is not a visual screenshot review.
- Fixed a fixture bug found by large preview tests: on macOS accepted sockets can
  inherit O_NONBLOCK. Fixture workers now explicitly select blocking I/O instead
  of truncating responses on WouldBlock. Earlier transient fixture failures were
  investigated rather than accepted as flaky test passes.

## Native HLS milestone

- Finite unencrypted TS/fMP4 HLS media playlists use the same Rust fragment tasks,
  checkpoints, shared budgets and local artifact verification as HTTP files.
- Immutable manifest recipes are retained for resume. Unsupported encryption,
  byte ranges, changing initialization, discontinuities and live inputs fail early.
- Local ffmpeg inputs are restricted by protocol and format allowlists.
- 28 Rust tests pass. Two opt-in real-executable tests generate local TS and fMP4
  HLS with ffmpeg, resolve through actual yt-dlp, download with Rust, remux, check
  duration + audio/video tracks via ffprobe and verify idempotent resume.
- Gopeed investigation: v2.0.0 HTTP fetcher has a 30s response-header timeout and
  15s body-read timeout. A complete-first materialization bridge is insufficient
  for large media. Do not ship/advertise it as a working general extension. The
  extension lifecycle/streaming decision still needs a correct implementation.

## Work order

1. Media metadata/quality planning, optional standalone yt-dlp and ffmpeg, cancellation and native HTTP tracks.
2. Shared JSON API, diagnostics, SDK/examples and reproducible external-agent workspaces.
3. Image-preview selection TUI and bounded preview service.
4. Gopeed extension using native selection and bridge protocol.
5. Additional providers and platform qualification where authentication/testing permits.

## Rules

A completed code path is not a verified real-site integration. Keep mock/offline tests,
real executable tests, network site tests and platform tests separately recorded.
No autonomous package installation in the CLI. No embedded agent. No third-party
upstream source import without checking the exact revision's license.

## Explicit recovery milestone

- `source.replace` verifies external refreshed URLs for unfinished native tasks.
- `source.refresh`/`dl refresh` re-extracts the exact HTTP media variant, validates
  retained children and commits private recipe/source changes atomically.
- Refresh never implicitly downloads, changes quality or discards checkpoints.
  No automatic refresh loop, cross-origin reuse or unverified byte append.
- 31 Rust tests pass, including source replacement and media parent/child refresh
  followed by resume. HLS playlist-level refresh remains unsupported.
- Dependency metadata exposed uuid's Rust 1.89 requirement; the workspace minimum
  was corrected to 1.89. Actual minimum-toolchain builds are still pending.

## Permission and lifecycle hardening

- New Unix native outputs are created 0600. ffmpeg outputs remain inside a 0700
  task-owned staging directory until budget/permission checks, then publish 0600.
  This does not change old files or claim Windows ACL isolation.
- CLI handles Unix SIGTERM as graceful cancellation, and Windows Ctrl-Break as
  well as Ctrl-C. Python SDK requests graceful cancellation before force-stop.
  Windows console/tree behavior is implemented but not locally qualified.
- Added a Linux/macOS/Windows stable + Linux Rust 1.89 CI matrix. It is configuration,
  not a completed remote run; this repository has not been pushed anywhere.
- Local verification: 31 regular Rust tests, real ffmpeg merge test, seven regular
  Python SDK/PTY/lifecycle tests, two opt-in real HLS tests, format and strict Clippy.

## Durable queue milestone

- Added explicit Rust worker and persisted job submit/get/list/cancel/retry APIs.
  Ordinary downloads remain one-call operations without a worker.
- Jobs freeze download options, bind probes/plans before payload work, deduplicate
  explicit request keys transactionally, and never expose private request inputs.
- Submission/cancellation works during an active transfer; an independent OS lease
  prevents a second worker. Startup marks abandoned jobs interrupted, not replayed.
- Four Rust queue tests cover idempotency/redaction, cancellation without network,
  concurrent enqueue + worker exclusion + same-task resume, and interrupted replay.
- Current local gate: 36 regular Rust tests, nine regular Python SDK/PTY tests,
  formatting and strict Clippy. Optional real media tests remain a separate gate.

## Observability and concurrent metadata

- Transactional, redacted task/job event journal with bounded cursor pagination.
- Independent metadata creation/planning remains available during worker transfer;
  transfer mutation is still exclusively leased. This is covered by the queue test.
- Media tasks track the expected input count so partially expanded children cannot
  appear to constitute a complete byte total. A two-track cancellation test covers it.
- Cursor ordering, pagination, persistence and redaction have dedicated fixture tests.

## HTTP credential boundaries

- Authenticated/custom-header sources refuse cross-origin redirects, while ordinary
  public redirects remain supported. No automatic Referer can expose a signed URL.
- Redirects refuse embedded credentials and HTTPS downgrades. Malformed headers fail
  before sending; private header values are marked sensitive in request structures.
- HLS cross-origin children keep only public request metadata, including dropping
  custom API keys, not just conventional Cookie/Authorization headers.
- Local redirect fixtures check zero requests at credential-bearing cross-origin
  destinations, public redirect success, signed Referer omission and userinfo refusal.

Latest local checks for these milestones: 43 regular Rust tests, the explicit real
ffmpeg merge test, nine regular Python SDK/PTY tests, and both real TS/fMP4 HLS
tests passed. Formatting, strict Clippy and diff whitespace checks passed. Python
LSP checks are clean; Rust LSP is unavailable here, so Cargo results are the Rust
check evidence. This does not qualify remote CI, Windows/Linux or real-site parity.

## Local release validation

Built the macOS arm64 release executable. The source-tree launcher passed an
isolated loopback smoke check: queued download, explicit worker, exact output,
no-network completed resume and event cursors. All eleven Python SDK/PTY/real-HLS
tests also passed against release using `DL_TEST_BINARY` and `DL_TEST_MEDIA=1`.
This is a local executable build, not a signed/distributed cross-platform package.

## First real media-site acceptance

Anonymous release tests now confirm one complete YouTube video and one Bilibili
video, with independent hashes, ffprobe metadata and beginning/middle/end decode
spot checks. This is not site-wide parity. Douyin fails for both its modal route
and canonical route; a historical Xiaohongshu video sample fails without confirmed
current link validity; fresh image-note acceptance remains missing. The WeChat
Channels share route is unsupported, and the local legacy session adapter is not
in Rust. No existing accounts were read or imported.

See [media-site-acceptance.md](media-site-acceptance.md) and
[media-site-results.json](media-site-results.json) for timings, source provenance,
agent-interface checks and comparison with the v2.7 source (not a same-host A/B
run of the original GUI). General file-format tests are not used as website
coverage evidence. Raw records/artifacts remain under ignored `work/` paths.

## Experimental native site routes and scoped accounts

Added Rust Douyin, Xiaohongshu/Rednote and WeChat Channels resolvers and
`account.login/status/import/clear` across API, CLI and SDK. Gallery selections
remain explicit. Metadata cookies are provider-scoped and never forwarded to
media/CDN transfers. Native formats with unverified resolution, and original-only
formats, require explicit quality selection. Cookie schema and numeric option
schema constraints are now discoverable. Workspaces include `docs/sites.md`.

Live qualification remains open: the old Douyin sample no longer exposes the
expected anonymous share metadata on this run; a fresh Chrome context also
showed a playback error. This has not been misreported as mandatory login.
Three freshly browser-discovered Rednote note links redirected to login.
Channels correctly requests a separate Yuanbao session; a fresh isolated browser
QR was presented for user authorization. No prior accounts were imported and
no full download from these three adapters is claimed. See [sites.md](sites.md)
for boundaries and dated evidence. Further QR/session testing and the changed
Douyin anonymous protocol remain required.

Local gates passed: 54 ordinary Rust tests plus the explicit real-ffmpeg test,
strict Clippy, formatting, and all 12 Python SDK/PTY/HLS tests against both debug
and rebuilt release executables. These include scoped-account privacy and schema
regressions. Rust LSP is unavailable; Cargo is the Rust validation authority.
No remote CI, minimum-toolchain, Linux/Windows or live-site success is implied.
