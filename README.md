# downloader-rust

Independent Rust downloader tool, not an embedded agent. One core owns transfers,
policy, checkpoints and structured errors. No legacy Go/Python business modules.

```sh
cargo build --locked -p dl-cli
./dl                              # persistent terminal workbench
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
The [persistent TUI workbench](docs/tui.md) supports repeated link entry, image
previews, explicit selection, shared batch budgets, durable queue/history,
scoped accounts and saved settings. The [public API/SDK/workspace](docs/api.md) supports custom
external tools. Optional [durable jobs and an explicit worker](docs/jobs.md), plus
cursor-based task/job events, reuse the same state. Finite unencrypted HLS (TS and fMP4) uses native fragment tasks.
[Experimental native site adapters and scoped accounts](docs/sites.md) cover
Douyin, Xiaohongshu/Rednote and WeChat Channels. Sampled native video downloads
passed for all three, plus explicit Xiaohongshu image selections. Douyin passed
without imported cookies and at 1080p with anonymous browser guest cookies.
These are sample-level checks, not full site parity; see the documented limits.
DASH, additional providers and Gopeed remain unimplemented.

Critical TUI control states are exhaustively model-checked; transfer arithmetic
and whole-file response guards have all-u64 Z3 checks, with explicit limits.
See [formal verification scope](docs/formal-checks.md). These are not a claim
that the entire downloader or external websites have been formally verified.

See [implementation and API](docs/rust-core.md). Runtime `capabilities` must report
what is actually connected, not the roadmap. No accounts or download data are
included. No remote repository has been configured.

## YouTube

```sh
./dl doctor
# Set a trusted executable path if yt-dlp is not on PATH:
export DL_YTDLP=/path/to/yt-dlp
./dl get 'https://www.youtube.com/watch?v=VIDEO_ID' -o ./downloads
./dl tui 'https://www.youtube.com/watch?v=VIDEO_ID' -o ./downloads
```

YouTube uses optional standalone yt-dlp; split tracks need ffmpeg on PATH (or
`DL_FFMPEG`). Nothing is installed automatically. Balanced defaults to at most
1080p within a 1 GiB content cap. If size is unknown, inspect the plan and opt in
with `--allow-unknown` (or `u` in the TUI); the cap still applies. In this checkout,
the previously prepared development executable is `.venv/bin/yt-dlp`.

Local release checks (POSIX shell):

```sh
python3 verification/check.py       # requires existing Z3, rustc, rustfmt
./scripts/build-dl.sh
DL_TEST_BINARY="$PWD/target/release/dl" python3 -m unittest discover -s tests -v
# Add DL_TEST_MEDIA=1 when the documented optional media tools are installed.
```

The launcher prefers release over debug. Rebuild release after core changes, or
invoke `target/debug/dl` explicitly during development.
