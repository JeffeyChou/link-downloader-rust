# Implementation and verification status

This snapshot covers Gopeed extension **0.5.1** and its companion in the same checkout. The CLI crate uses a separate version. Use `dl capabilities` to inspect the installed build and `dl doctor` to check optional executables.

## What has been exercised

| Area | Implementation and evidence | Boundaries |
| --- | --- | --- |
| [Rust transfers](rust-core.md) | Native HTTP(S), parallel ranges, SQLite checkpoints, transfer budgets, SHA-256 and no-overwrite publication. Loopback regressions exercise interrupted transfers, changed validators, malformed ranges, and lost or truncated temporary files. | Server validators are trusted. An independently calculated local digest alone cannot authenticate a remote file. |
| [Gopeed](gopeed.md) | Desktop 2.0 backend on macOS, using an isolated queue. Tested real task creation, selection, pause, resume and completion callbacks. The paired folder from the installer was loaded into the macOS backend and used for a decodable HLS download. | OS protocol dispatch, desktop GUI dialogs and launch after a real sign-in still need verification on each platform. The macOS login item passed plist validation. |
| [Desktop setup](installation.md) | macOS ARM64 tests exercised real pinned yt-dlp and FFmpeg installation, version checks, repeated setup, service replacement, uninstall and partial file preservation. A local Swift app self-test ran the embedded CLI and hdiutil verified its DMG. An isolated installation test copied the official Gopeed app into a temporary home, loaded its real backend, paired the extension and downloaded two HLS segments that the provisioned FFmpeg decoded. | Desktop clicks, automatic Gopeed provisioning on a clean machine, real OS login, and an end-to-end upgrade to a newer published version require separate checks. No publisher certificates were available for signing or Apple notarization. |
| [Quark](cloud.md) | An authenticated owner share completed 12 files totaling 38.77 GB, with provider CRC64 and independent SHA-256 block checks. A large task resumed after restart. Personal folder listing and a selected file matched the share. | The owner path avoided a cloud copy. A third-party save, a second live account and provider-specific expiry during transfer remain to be tested. |
| Baidu and 123 Cloud | Live public folder listings and QR generation. Implemented account-bound transfer, personal folder URLs and opt-in 123 quota fallback. | Authenticated downloads, personal folders, real quota fallback and browser credential exchange need live tests. Baidu interactive download CAPTCHA is unsupported. |
| MEGA | Public file and folder samples, local CTR decryption, verification of the plaintext MAC, Gopeed pause/resume and verified cache release. Corruption and out-of-order reads covered by local tests. | Share links only. Private cloud transfers can require extra disk space equivalent to the selected payload. |
| Bilibili and YouTube | Live Bilibili two-track download and merge, favorites, multi-part selection, timed clips and ASS comments. A public YouTube playlist produced a playable clip from a selected entry. | Up to 200 collection entries. Private favorites need account testing. Generated streams restart after interruption. A controlled HTTP expiry test exercised signed track refresh with matching validators. |
| [Sites and galleries](sites.md) | Live X and Instagram galleries with a selected image decoded from each. Earlier native tests covered Douyin, Xiaohongshu, WeChat Channels and public Telegram embeds. | Site changes, regions, authorization and challenges affect availability. No Telegram login or private chat access. See [historical site samples](media-site-acceptance.md). |
| [Media](media.md) | Real ffmpeg and ffprobe with local tracks. The unpaired ZIP was extracted, installed and paired through the Gopeed backend. A local `#dl-media` page resolved to HLS, downloaded both segments and produced a decodable TS file. Static and JavaScript-rendered media were detected on local test pages. | The Rust HLS path excludes encrypted, live and byte-range playlists. DASH fragments, whole-playlist refresh and DRM are out of scope. Discovery is best effort. |
| [Sign-in](cloud.md) | QR generation and the switch to a dedicated Chromium window were exercised on macOS. Account isolation, switching, migration and stale bindings have regression tests. | Receiving a QR does not establish a completed login. Phone approval and provider challenges require user interaction. |
| [CLI, API and SDK](api.md) | Shared plans, explicit batch selection, Python client, generated workspaces, [jobs, worker and events](jobs.md). The terminal cloud browser and worker start/stop were exercised on macOS. | CLI and Gopeed have separate queues. Do not infer completion from successful resolution or enqueueing. |
| [BitTorrent](torrent.md) | Standalone Rust client with file selection, budgets and piece verification. Gopeed handles magnets and torrents itself when using the extension. | CLI and Gopeed transfer settings are independent. |

## Transfer performance

On 2026-12-16, Gopeed Desktop 2.0 on macOS repeatedly timed out while a
Quark block was still arriving. Some 4 MiB responses took 25–40 seconds,
longer than the [15-second HTTP body read timeout](https://github.com/GopeedLab/gopeed/blob/v2.0.0/internal/protocol/http/fetcher.go#L32-L38).
Dropping the local response used to discard unfinished reads. The bridge
now lets admitted attempts finish the current block for at most 90 seconds
after disconnect. Queued work loses admission and each retry needs live
demand. Status stops reporting stale throughput after 15 seconds without
a completed block. Local tests cover disconnection during a response,
retry from the validated cache, shutdown and cancelled permit acquisition.
The live tasks retained their original byte counts across pause, service
restart and resume. The change cannot guarantee a minimum upstream speed
or continuous writes while waiting for a slow block.

Both tasks completed, totaling 24,896,439,290 bytes. The two outputs
matched the storage service's CRC64 values, all 5,937 persisted SHA-256
block digests and the multipart ETags reconstructed from 20 MiB parts
(605 and 583 parts). Both cache payloads were released. The separate
Quark web API `md5` fields differed from the local whole-file MD5s.
The cause of that metadata discrepancy remains unconfirmed. The
production Quark check uses the OSS CRC64 response header. Reconstructing
the ETags was an independent check specific to these two objects.
FFmpeg decoded the first video and audio tracks of both outputs from
start to finish with no reported errors.

Gopeed wrote an aggregate 7.40 MB/s over the 55-minute, 39-second
post-restart sample. The fastest approximately one-minute window averaged
10.62 MB/s. File-level settings varied during the run. Holding the limit
at eight per file, aggregate throughput changed substantially over time.
This measurement did not reproduce the earlier 27 MB/s rate.

On one Quark account, a 72-second run with two active files averaged 27.40 MB/s in adaptive mode. A separate 64-second run with three files averaged 28.38 MB/s. Network, cache and account conditions varied. These samples cannot establish a guaranteed rate or a controlled speedup. Use `dl gopeed status` to inspect current reads. The [Gopeed settings](gopeed.md) explain the per-file limit, backoff and automatic probing.

## Development checks

Run from the repository root with the Rust toolchain, Python and Z3 already installed. The [formal checks](formal-checks.md) cover specific transfer and state guards with explicit assumptions. Real account and desktop checks are separate from automated regression tests.

```sh
cargo fmt --all -- --check
python3 verification/check.py
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
./scripts/build-dl.sh
DL_TEST_BINARY="$PWD/target/release/dl" python3 -m unittest discover -s tests -v
```

With ffmpeg, ffprobe and yt-dlp installed, run the optional media checks too.

```sh
cargo test --locked -p dl-core --test native -- --ignored
DL_TEST_BINARY="$PWD/target/release/dl" DL_TEST_MEDIA=1 python3 -m unittest discover -s tests -v
```

For a Gopeed release, check both JavaScript entry points and package the unpaired extension from a clean checkout. The packager writes a versioned ZIP and a SHA-256 file under `dist/` and refuses to overwrite existing output. The archive contains the manifest, two scripts and the GPL-3.0-only license. The native archives below already embed this extension in the Rust executable.

```sh
node --check gopeed/dl-bridge/index.js
node --check gopeed/dl-bridge/discover.js
python3 scripts/package-extension.py
```

Keep the Gopeed installation directory, pairing token, state database, signed URLs, QR images, browser profiles and test downloads private. A release ZIP must never be built from the paired directory returned by `dl gopeed setup`.

## Native releases

[Release Gopeed packages](../.github/workflows/release.yml) builds the tagged source on Windows x64, Linux x64/ARM64 and macOS Intel/Apple Silicon. A push of `dl-bridge-vX.Y.Z` starts the workflow. To build a pre-existing tag, use **Actions → Release Gopeed packages → Run workflow** on main and enter the full tag. The tag must match the manifest version. The packaging helper comes from the workflow revision. The Rust binary, extension and license come from the tag.

The build jobs run `cargo build --locked --release`. For 0.4.3 and later the launcher runs with desktop opening disabled in a temporary profile. Checks cover a private binary copy, service reuse, creation and removal of a login item, pairing the tagged extension, rejecting a different profile on the same port and stopping the service. This tests the executable on the runner without a desktop, provider account or download history. Windows archives use ZIP. Linux and macOS archives use tar.gz to preserve executable permissions. Starting with 0.4.3 each native package includes a desktop launcher alongside `START.txt` and `LICENSE`. The 0.5.0 release candidate failed on both Linux runners because the upstream FFmpeg binary required glibc 2.43. It was not published. From 0.5.1 the launchers provision missing Gopeed and media tools from pinned upstream downloads. Browsers remain separate.

Tagged builds test the standalone media adapters in a disposable profile, then create the Windows EXE, macOS DMGs and Linux DEB and RPM packages. The test for the real media tools downloads and runs both pinned binaries. Run it explicitly with `cargo test --locked --release -p dl-cli --bin dl real_media_install -- --ignored`. On Windows the workflow exercises silent setup and removal. On macOS it validates the bundle, CLI self-test and disk image. On Linux it validates the desktop entry, RPM metadata and DEB payload.

After all builds pass, the workflow computes SHA256SUMS for 13 packages and requests GitHub build attestations on tag pushes. Publication starts with a draft. An existing release keeps its visibility and its previous assets. A conflicting same-name digest stops the upload. Use a new version for changed binaries. See [installation and signing](installation.md) for verification and optional publisher credentials.
