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
