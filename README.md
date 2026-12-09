# downloader-rust

Independent Rust downloader tool, not an embedded agent. One core owns transfers,
policy, checkpoints and structured errors. No legacy Go/Python business modules.

```sh
cargo build --locked -p dl-cli
./dl capabilities
./dl get 'https://example.org/archive.zip' -o ./downloads
./dl api describe
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Implemented: native HTTP(S), parallel Range requests, validated resume,
SQLite state, byte budgets and local SHA-256. The optional standalone yt-dlp
adapter resolves metadata/collections; Rust downloads HTTP media tracks and
ffmpeg stream-copies split video/audio. See [media boundaries](docs/media.md).
Image TUI, segmented media, additional providers and Gopeed are still in progress.

See [implementation and API](docs/rust-core.md). Runtime `capabilities` must report
what is actually connected, not the roadmap. No accounts or download data are
included. No remote repository has been configured.
