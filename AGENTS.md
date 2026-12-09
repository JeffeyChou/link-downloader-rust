# Project rules

This product is a downloader TOOL for humans and external agents. Do not add an
embedded model, autonomous reasoning loop or hard-coded agent workflow.

- Rust owns one task/state system. Do not call legacy vdl/pandl modules.
- Basic download(url) should cover ordinary tasks; expose composable APIs for
  external programs and document errors sufficiently for recovery.
- yt-dlp may be an optional executable adapter. ffmpeg handles media processing.
- Keep secrets out of public API results, logs, fixtures and commits.
- Preserve partial files, validate Range/validators, never silently overwrite output.
- Run cargo fmt, cargo test and clippy -D warnings before milestone commits.
- State unsupported capabilities honestly. Credentials/platform-dependent tests
  are not replaced by mock success. Record remaining work in docs/STATUS.md.
- Do not create/push a remote or publish packages without explicit authorization.
