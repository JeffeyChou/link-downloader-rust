# downloader-rust

Independent Rust downloader tool, not an embedded agent. One core owns transfers,
policy, checkpoints and structured errors. No legacy Go/Python business modules.

```sh
cargo build --locked -p dl-cli
./dl capabilities
./dl get 'https://example.org/archive.zip' -o ./downloads
./dl api describe
./dl tui 'https://example.org/image.png'
./dl workspace init ./work/my-tool
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Implemented: native HTTP(S), parallel Range requests, validated resume,
SQLite state, byte budgets and local SHA-256. The optional standalone yt-dlp
adapter resolves metadata/collections; Rust downloads HTTP media tracks and
ffmpeg stream-copies split video/audio. See [media boundaries](docs/media.md).
The [image-preview TUI](docs/tui.md) supports explicit collection selection and
shared batch budgets. The [public API/SDK/workspace](docs/api.md) supports custom
external tools. Optional [durable jobs and an explicit worker](docs/jobs.md), plus
cursor-based task/job events, reuse the same state. Finite unencrypted HLS (TS and fMP4) uses native fragment tasks.
[Experimental native site adapters and scoped accounts](docs/sites.md) cover
Douyin, Xiaohongshu/Rednote and WeChat Channels. Sampled native video downloads
passed for all three, plus explicit Xiaohongshu image selections. Douyin passed
without imported cookies and at 1080p with anonymous browser guest cookies.
These are sample-level checks, not full site parity; see the documented limits.
DASH, additional providers and Gopeed are still in progress.

See [implementation and API](docs/rust-core.md). Runtime `capabilities` must report
what is actually connected, not the roadmap. No accounts or download data are
included. No remote repository has been configured.

Local release checks (POSIX shell):

```sh
./scripts/build-dl.sh
DL_TEST_BINARY="$PWD/target/release/dl" python3 -m unittest discover -s tests -v
# Add DL_TEST_MEDIA=1 when the documented optional media tools are installed.
```

The launcher prefers release over debug. Rebuild release after core changes, or
invoke `target/debug/dl` explicitly during development.
