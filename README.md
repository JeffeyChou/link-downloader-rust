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

Initial milestone: native HTTP(S), parallel Range requests, validated resume,
SQLite state, byte budgets and local SHA-256. Optional yt-dlp, ffmpeg, image TUI,
provider adapters and Gopeed integration are subsequent milestones.

See [implementation and API](docs/rust-core.md). Runtime `capabilities` must report
what is actually connected, not the roadmap. No accounts or download data are
included. No remote repository has been configured.
