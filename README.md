# downloader-rust

Independent Rust downloader tool, not an embedded agent. One core owns transfers,
policy, checkpoints and structured errors. No legacy Go/Python business modules.

## Quick start

```sh
./scripts/build-dl.sh             # or: cargo build --locked -p dl-cli
./dl doctor                       # shows whether yt-dlp / ffmpeg are available
./dl 'https://www.youtube.com/watch?v=VIDEO_ID'
./dl 'https://example.org/archive.zip' -o ~/Downloads
./dl 'magnet:?xt=urn:btih:…'      # or a .torrent URL / local .torrent file
```

`dl URL` (same as `dl get URL`) shows a progress bar and prints `Saved: <path>`.
Useful options:

| Option | Meaning |
| --- | --- |
| `-o DIR` | Output directory (default: current directory) |
| `-q balanced\|small\|original\|audio` | Video quality; balanced is at most 1080p |
| `--max-bytes 4G` | Size cap (default 1G); accepts K/M/G/T suffixes |
| `--allow-unknown` | Allow sources whose size is not known in advance |
| `--files 0,2` | Which torrent files or playlist/album items to download (numbers are listed) |
| `--json` | Print one JSON result for scripts instead of text |

Other everyday commands: `dl tasks` lists downloads with their IDs, `dl resume ID`
continues an interrupted download (Ctrl-C keeps partial data), and `dl account`
manages scoped site cookies. Failures print a one-line reason plus what to do next.

### YouTube, Bilibili and other video sites

These need the external `yt-dlp` executable, and `ffmpeg` to merge separate video
and audio tracks. Nothing is installed automatically:

```sh
brew install yt-dlp ffmpeg        # or: pipx install yt-dlp
./dl doctor
./dl 'https://www.youtube.com/watch?v=VIDEO_ID' -o ./downloads
```

`dl` looks for `DL_YTDLP`, then `yt-dlp` on `PATH`. The `./dl` launcher also uses
this checkout's `.venv/bin/yt-dlp` when neither is set. `DL_FFMPEG` overrides ffmpeg.
If a video's size is unknown, re-run with `--allow-unknown`; the cap still applies.

### Gopeed as a graphical front end

```sh
./dl serve        # keep running; paste the printed token into the extension
```

Install `gopeed/dl-bridge` in Gopeed (Extensions → install from folder). Video
site and Telegram links pasted into Gopeed are then resolved by dl, downloaded by
Gopeed, and split video/audio is merged by dl. See [docs/gopeed.md](docs/gopeed.md)
for what is and is not supported.

### Scripts and external agents

Every command, including the hidden composable ones (`probe`, `plan`, `execute`,
`jobs`, `worker`, `events`, `api call` and others), returns the JSON envelope
documented in [docs/api.md](docs/api.md). Run `./dl api describe` for the schema.
The Python SDK in `sdk/python` uses `dl api call`.

## Development

```sh
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Implemented: native HTTP(S), parallel Range requests, validated resume,
SQLite state, byte budgets and local SHA-256. The optional standalone yt-dlp
adapter resolves metadata/collections; Rust downloads HTTP media tracks and
ffmpeg stream-copies split video/audio. See [media boundaries](docs/media.md).
The [public API/SDK/workspace](docs/api.md) supports custom external tools,
including image previews, explicit collection selection and shared batch budgets.
Optional [durable jobs and an explicit worker](docs/jobs.md), plus cursor-based
task/job events, reuse the same state. Finite unencrypted HLS (TS and fMP4) uses
native fragment tasks.
[Experimental native site adapters and scoped accounts](docs/sites.md) cover
Douyin, Xiaohongshu/Rednote, WeChat Channels and public Telegram posts (photos,
videos and albums the anonymous web view publishes; no Telegram login). Sampled native video downloads
passed for all three, plus explicit Xiaohongshu image selections. Douyin passed
without imported cookies and at 1080p with anonymous browser guest cookies.
These are sample-level checks, not full site parity; see the documented limits.
[BitTorrent](docs/torrent.md) (magnet, `.torrent` URL or file) runs on the
embedded librqbit library with file selection, budgets, verified-piece resume
and no seeding after completion. A [Gopeed extension](docs/gopeed.md) uses
`dl serve` to resolve links that Gopeed then downloads. DASH and additional
providers remain unimplemented.

Transfer arithmetic and whole-file response guards have all-u64 Z3 checks, with
explicit limits.
See [formal verification scope](docs/formal-checks.md). These are not a claim
that the entire downloader or external websites have been formally verified.

See [implementation and API](docs/rust-core.md). Runtime `capabilities` must report
what is actually connected, not the roadmap. No accounts or download data are
included. No remote repository has been configured.

Local release checks (POSIX shell):

```sh
python3 verification/check.py       # requires existing Z3 and rustfmt
./scripts/build-dl.sh
DL_TEST_BINARY="$PWD/target/release/dl" python3 -m unittest discover -s tests -v
# Add DL_TEST_MEDIA=1 when the documented optional media tools are installed.
```

The launcher prefers release over debug. Rebuild release after core changes, or
invoke `target/debug/dl` explicitly during development.
