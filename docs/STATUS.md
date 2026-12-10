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
  for large media. (Resolved 2026-12-09 by handing Gopeed the direct requests
  instead; see the Gopeed section below.)

## Work order

1. Media metadata/quality planning, optional standalone yt-dlp and ffmpeg, cancellation and native HTTP tracks.
2. Shared JSON API, diagnostics, SDK/examples and reproducible external-agent workspaces.
3. Image-preview selection TUI and bounded preview service.
4. Gopeed extension using native selection and bridge protocol (done 2026-12-09, docs/gopeed.md).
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


## Native-site live acceptance follow-up (2026-12-09)

This supersedes the pending-native-site observations above, not the unrelated
protocol/platform backlog.

- Douyin: the same work completed from a new state with zero imported cookies
  (1024×576 H.264/AAC, 159,299,022 B). Fresh anonymous browser guest cookies,
  without an account login, also enabled the desktop modal SSR route and a
  default-balanced 1920×1080 download (199,797,473 B, 192 MiB cap). Earlier missing
  mobile metadata was intermittent and is not fully explained; no mandatory
  login or deletion claim was made. Guest cookies can expire.
- Xiaohongshu: a current full token-bearing link with the authorized session
  completed a 42-second portrait video. One image note and an explicit three-of-nine
  image selection also completed. Initial Rednote discovery links lacked share
  tokens; the previous description of those links as complete was incorrect.
- Channels: a fresh, user-authorized Yuanbao session completed an unencrypted
  720×1280 H.264/AAC video. Applicable parent-domain SSO cookies were narrowed
  to the exact Yuanbao host. Default-balanced one-call download also succeeded.
  No old accounts or Yuanbao conversations were read.
- Every video has an independent full-file hash, ffprobe metadata and three
  decode spot checks. Images have hashes and frame decoding. Frozen plans and
  selected batches remain idempotent. These checks do not establish source
  authenticity or full-site parity.

Live-driven fixes include safe zero-progress whole-file HTTP 200 handling;
range-capability-only tolerance before retained bytes exist; cookie JSON-value
round trips without attribute injection; a shared bounded MP4 prefix inspector;
portrait resolution; exact empty-Map/URI-encoded JSON parsing without JS
execution; one-time gallery registration; filename suffix preservation and
blank-title fallback. Private metadata and cookies remain outside Git and public
responses. No metadata cookies are sent to media/CDN requests.

Local final gates: 65 ordinary Rust tests and the explicit real-ffmpeg integration
passed, as did formatting, strict Clippy, diff checks, and all 12 Python SDK/PTY/
real-HLS tests against both debug and rebuilt release. The final release also
checked eight distinct recorded artifact hashes through completed-task resume
without new tasks, then performed fresh one-call WeChat and Xiaohongshu downloads
with `allow_unknown=false`; both matched the independently decoded artifacts.
See [native-site-results.json](native-site-results.json),
[native-site-release-smoke.json](native-site-release-smoke.json) and
[sites.md](sites.md) for scoped evidence and timing definitions.

Rust LSP remains unavailable; Cargo is the Rust validation authority. Locked
package metadata declares no dependency MSRV above 1.89, but 1.89 itself was not
run. No remote CI, Linux/Windows qualification or publication was performed.
Live Photo, Douyin image/music samples, private/paid/encrypted/live content,
generic extractor collection loops, automatic embedded QR login, Gopeed and the
other protocol providers remain outside this completed sample-level milestone.


## Persistent workbench and formal safety gates (2026-12-09)

The first terminal-productization stage now has a persistent link/command input,
source/preview cards, a selectively executed durable queue, task/artifact history,
scoped account instructions/import/confirmed clear, saved settings and explicit
cancel/resume/refresh entry points. Plain `dl` opens the workbench; CLI/API/SDK
remain available. It is deterministic, not a model or natural-language agent.

Confirmed batches reuse core jobs, worker/writer leases and frozen bindings.
`job.run` executes only the selected job; opening/reopening the UI does not start
old queued work. `jobs.recover` is explicit and requires the worker lease. UI
shutdown checkpoints its active work and preserves pending jobs. Exit JSON says
`closed`, with the last completed result and remaining queue IDs, rather than
claiming that a multi-job session fully completed. Preferences live in the same
private SQLite; they do not alter existing jobs or ordinary CLI/API defaults.

Formal checks are now a project rule, not a synonym for regression coverage:

- The production Rust control reducer has private state fields and is explored
  to closure: **2,270 reachable states,
  43,130 transitions and 14 checked properties**,
  with no trace-depth bound and the actual 64-pending-job capacity.
- Navigating away invalidates both ready and in-flight confirmations. A late plan
  result cannot resurrect a hidden action; this is part of the model and the
  real terminal integration checks.
- Z3 5.4.1 - 64 bit discharged six all-u64 obligations for
  overflow-safe content/range guards and safe fresh whole-file HTTP 200 handling.
  Removing overflow or retained-byte protection produced counterexamples.
- Production guards and SMT formulas are generated from one restricted expression
  source. The gate rejects generated-code drift, solver unknown/timeouts and
  malformed checker results. The report records source hashes.

The model does not prove UI/ID wiring, SQLite/OS crash behavior, complete batch
accounting, credential isolation, providers or decoder correctness. See
[formal-checks.md](formal-checks.md) and `verification/last-report.json` for the
trusted base, exact claims and remaining proof work. CI has an explicit solver
provisioning/check job configured; no remote CI was run.

Final local gates passed: formatting, strict all-target Clippy, 65 retained Rust
regressions plus explicit real-ffmpeg integration, and 15 Python SDK/PTY/real-HLS
integration checks against both debug and rebuilt release. The five PTY cases
cover repeated link input, unrelated queued-job isolation, cross-page confirmation
invalidation, close/restart/manual recovery, saved defaults, masked input and
file-based scoped account operations. These validate wiring, not all behaviors.
One intermediate PTY assertion mistook an old activity-log message for a current
confirmation; it now waits for the actual dialog border/title. No flaky pass was
accepted. Python diagnostics are clean on changed scripts; Rust LSP is unavailable,
so Cargo is the compiler authority.

Release SHA-256: `b94e85492b75a8b9b3ed26cb6ab8e372563e2bf91771a9f98f49383f22084b31`. The source launcher was checked with the local
optional yt-dlp/ffmpeg executables. No accounts/downloads were moved, no hidden
browser or worker was added, and nothing was pushed or published. Full visual
polish, native terminal-image protocols, Windows/MSRV qualification, the remaining
formal obligations and the broader provider backlog are not claimed complete.


## Workbench removed; simpler everyday CLI (2026-12-09)

The ratatui terminal workbench (`dl` with no arguments, `dl tui`) was removed at
the user's request, together with its private preferences (`settings.get/set`),
its finite control model and the five PTY tests. Core operations, jobs, worker,
`job.run`, `jobs.recover`, previews, batches and the Python SDK are unchanged.
Previously saved workbench preferences stay inert in existing state databases.

The CLI is now oriented around one call: `dl URL` (or `dl get URL`) resolves,
plans and executes through the public core steps, draws a progress line on an
interactive stderr and prints `Saved: <path>`. Failures print the message, up to
three causes and a concrete next step per error code (install yt-dlp,
`--allow-unknown`, `--max-bytes 4G`, `-o`, `dl resume ID` …). `dl resume`,
`dl tasks` (parent tasks only) and `dl doctor` are also human-readable. `--json`
restores the exact previous envelope for these commands, and `--json get` still
calls the one-step `download` operation. All other commands are hidden from the
short help and always print JSON. `--max-bytes` accepts K/M/G/T suffixes, a
scheme-less `www…` link gets `https://`, and download options given before a
subcommand are refused instead of silently ignored.

Root cause of "YouTube does not work": `yt-dlp` was not on PATH and the JSON
error did not make that obvious. The `./dl` launcher (and `dl.cmd`) now exports
this checkout's `.venv` yt-dlp when `DL_YTDLP` is unset and none is on PATH; the
binary itself still never searches or installs tools.

Verification: formal gate now covers the six all-u64 SMT obligations and two
mutation controls only (rustc no longer required). 68 Rust tests, strict Clippy,
formatting, and 10 Python SDK/media tests passed against debug and release
(`DL_TEST_MEDIA=1` on release). Live release checks: YouTube "Me at the zoo"
(balanced, 727 KiB), Big Buck Bunny `-q small` (48.9 MiB MKV), and Big Buck Bunny
balanced interrupted by SIGINT at 23.8 MiB then `dl resume` to a 1920×1080
video+audio MP4 (279.3 MiB, ffprobe-checked). PTY progress was checked with a
pseudo-terminal capture, not a visual review. Windows `dl.cmd` changes are untested.


## BitTorrent milestone (2026-12-09)

Added native BitTorrent through the embedded librqbit 9.1.0 library
(Apache-2.0; `rust-tls` feature, default features off). Transitive licences were
audited with `cargo metadata`: all permissive except `option-ext` (MPL-2.0, via
`directories`, used unmodified) and `r-efi` (MIT option available).

- Sources: magnet (with `x.pe` peer hints), `.torrent` over HTTP(S) or
  `application/x-bittorrent`, and local `.torrent` files (`file://`; the CLI
  converts paths). Metainfo is saved privately; info hash, magnets and tracker
  URLs never appear in public probes.
- One task per torrent, with one durable segment whose `done` is verified bytes.
  `options.files` / `--files` select files; the budget applies to the selected
  total before transfer. Staging is task-owned; publication is hard-link without
  overwrite; completed resume rechecks SHA-256 artifacts.
- No inbound listener/UPnP/LSD/persistence; upload only during download; no
  seeding after completion. `NO_PEERS` after 180 s without metadata or 600 s
  without verified progress keeps pieces for resume.
- CLI lists numbered torrent files before downloading and shows "verifying"
  instead of a decaying speed at 100 %.

Evidence: three offline loopback integration tests (selection, budget, exact
bytes, staging cleanup, completed resume, OUTPUT_EXISTS, ARTIFACT_CHANGED,
cancel with retained verified bytes then resume, `..` path refusal). Live
release checks downloaded the legal Debian 13.8.0 amd64 netinst image (758 MiB)
via its official `.torrent` URL (27 s) and a bare DHT magnet (26 s); both
matched Debian's published SHA-256. Full Rust suite, strict Clippy, formatting,
formal gate and 10 Python SDK/media tests (release, `DL_TEST_MEDIA=1`) passed.
Not covered: seeding, inbound peers, v2-only torrents, Windows.


## Public Telegram posts and CLI item selection (2026-12-09)

Per the user's scope decision, Telegram support is public posts only: no login,
MTProto or Bot API. A native resolver reads the anonymous t.me embed. Single
media become native HTTP probes (size/validators/resume from the CDN); albums
become explicit collections; `?single` selects one album message. Media hosts
are restricted to HTTPS telesco.pe/cdn-telegram.org. Private `t.me/c/` links,
missing/private posts and media not published to the web view fail with
explicit codes. Telegram has no account route.

The CLI now lists numbered items for any collection (Telegram albums,
Xiaohongshu galleries, yt-dlp playlists) and `--files 0,2` expands the chosen
entries into one shared-budget batch. Nothing is selected implicitly.

Evidence: three Telegram unit tests on synthetic embed markup (routes, album
parsing, `?single`, too-large media, error page, foreign CDN refusal) plus route
tests. Live release checks against @telegram/@durov public posts are recorded in
docs/sites.md (videos decoded fully with ffmpeg). Full Rust suite, Clippy and
formatting passed.


## Fix: concurrent first use of a fresh state directory (2026-12-09)

While checking the Telegram milestone, `test_sigterm_is_graceful` failed once in
four runs with `STATE_ERROR: database is locked`. The commit for that milestone
had already been made when the failure was noticed; it is fixed here rather
than accepted as a flaky pass. Cause: two processes initializing a brand-new
state directory both tried to switch SQLite to WAL, which needs an exclusive
lock and does not use the busy handler. A stress script reproduced 13 failures
in 240 concurrent processes. `Store::open` now serializes initialization with a
blocking `init.lock` file lock and never re-switches an existing WAL database.
A multi-process regression test (`crates/dl-cli/tests/state.rs`, 300 processes)
failed 29 times without the fix and passes with it; an in-process thread variant
could not reproduce the race (POSIX locks are per process) and was not kept.
After the fix: 0 failures in 480 stress processes and 0 in 15 consecutive Python
suite runs.


## Gopeed front end (2026-12-09)

`dl serve` is a loopback-only bridge (axum, 127.0.0.1, Host check against DNS
rebinding, bearer token stored 0600 as `serve-token`). The `gopeed/dl-bridge`
extension calls it from Gopeed's `onResolve` for YouTube, Bilibili, Telegram,
Douyin, Xiaohongshu/Rednote and WeChat Channels links. dl probes and selects a
quality as usual and returns a Gopeed `Resource` of direct HTTP requests; Gopeed
transfers them itself, so its fetcher timeouts no longer matter. Split
video/audio comes back as two labelled files; each part's `onDone` reports its
path and dl stream-copies the merge once all parts are present (confined to the
plan's exact part names in one folder, symlinks refused, staged then hard-linked
without overwrite).

Only public headers are handed out; sources needing cookies/authorization fail
with `COOKIE_SCOPE`. HLS/DASH-only media, playlists and torrents are not handed
off (torrents go to Gopeed's own BitTorrent engine). Signed URLs expire, so a
Gopeed task resumed hours later may need a fresh resolve. A custom Gopeed proxy
also applies to extension requests and makes the loopback bridge unreachable.
Merge results appear in the `dl serve` log, not in Gopeed.

Evidence: unit tests for header export and merge-part confinement; integration
tests for split/single/cookie/HLS/budget handoffs (fake extractor, loopback
HTTP) and for the `dl serve` process (port 0, token mode, 401/403/400).
Live, against the user's Gopeed 1.9.3 on macOS through its local API (extension
installed in developer mode, tasks created the way its UI does with
`tasks/batch`): Telegram @telegram/459 video (decoded), @durov/373 nine-item
album (nine tasks), YouTube "Me at the zoo" as two tracks merged by dl into a
19 s H.264/AAC mp4 with parts removed, plus the error shown in Gopeed for an
unsupported link and for a stopped bridge. Gopeed's own UI flow (clicking) was
not exercised; Windows/Linux Gopeed builds were not tested.
