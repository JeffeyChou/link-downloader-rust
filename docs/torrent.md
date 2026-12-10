# BitTorrent

`dl` downloads BitTorrent content with the embedded
[librqbit](https://github.com/ikatson/rqbit) 9.1.0 library (Apache-2.0), inside
the same Rust task/state system as HTTP. No external torrent client is used.

```sh
dl 'magnet:?xt=urn:btih:…'                     # metadata from DHT/trackers/peers
dl 'https://example.org/image.iso.torrent'      # .torrent over HTTP(S)
dl ./image.iso.torrent -o ~/Downloads           # local .torrent file
dl ./multi.torrent --files 0,3                  # only some files (numbers are listed)
dl --json probe 'magnet:?…'                     # list files without downloading
```

Only download content you have the right to download. Test fixtures in this
repository are generated locally; live checks use official Linux images.

## Behaviour and invariants

- **Sources**: `magnet:` links (with optional `x.pe=ip:port` peer hints), HTTP(S)
  URLs whose path ends in `.torrent` or that serve `application/x-bittorrent`
  (at most 16 MiB), and `file://…/*.torrent` (the CLI converts local paths).
- **Identity**: the saved metainfo fixes the info hash. Resume re-adds exactly
  that metainfo and refuses a session whose info hash differs (`SOURCE_CHANGED`).
  Magnets, tracker URLs (which can embed private passkeys) and the info hash stay
  in private state; public probes expose only the name, sizes and file list.
- **Selection**: probe `entries` are the files (`id` = file index, padding files
  omitted). `files` in options (CLI `--files`) selects a subset; default is all.
  Unknown indices fail with `NOT_FOUND`. `files` is refused for non-torrents.
- **Budget**: the selected byte total comes from metainfo and must fit
  `max_bytes` before any transfer (`BUDGET_EXCEEDED`). Unknown sizes do not occur.
- **Integrity**: progress counts only bytes of pieces whose SHA-1 librqbit has
  verified. After a restart librqbit re-hashes the staging files before reuse, so
  retained bytes are never trusted unverified. Completed files additionally get a
  local SHA-256 artifact record, which `resume` rechecks (`ARTIFACT_CHANGED`).
- **Paths and publication**: payload is written only into a task-owned staging
  directory `.dl-<task>.torrent-staging` next to the destination. Path components
  that are empty, `.`, `..`, contain separators/NUL/control characters, or
  symlink entries are refused before a session starts (`UNSAFE_PATH`; librqbit
  also rejects `..`). Published names are sanitized. A single-file torrent
  becomes `<output>/<name>`, a multi-file torrent `<output>/<name>/<path>`.
  The destination must not exist; files are hard-linked without overwriting and
  the staging directory is removed only after completed state is durable.
  Unselected files that share boundary pieces may get partial bytes in staging;
  they are never published and are removed with staging.
- **Network**: DHT (no persistence) and the torrent's trackers are used. There is
  no inbound listener, no UPnP, no LAN discovery and no session file outside
  `DL_HOME`. Peers may download from us **while** this process downloads, as is
  normal for BitTorrent; there is no seeding after completion.
- **Cancellation and stalls**: Ctrl-C/SIGTERM pauses with verified pieces kept
  (`dl resume ID`). A magnet without metadata after 180 s, or a transfer without
  verified progress for 600 s, pauses with `NO_PEERS`; resume later.

## Evidence (2026-12-09)

- Offline integration (`crates/dl-core/tests/torrent.rs`): a loopback librqbit
  seeder with no DHT/trackers. Covers `.torrent` listing without network, budget
  and selection errors, a selected two-of-three-file magnet download with exact
  bytes, unselected file not published, staging removal, completed-resume
  verification, `OUTPUT_EXISTS`, `ARTIFACT_CHANGED`, mid-transfer cancellation
  with retained verified bytes and resume to exact bytes, and a `..` path torrent.
- Live (release build): Debian 13.8.0 amd64 netinst (758 MiB) through the
  official `.torrent` URL in 27 s and through a bare magnet (metadata from DHT)
  in 26 s. Both SHA-256 values matched Debian's published `SHA256SUMS`.

## Not supported / not claimed

Seeding after completion, inbound connections/port forwarding, BitTorrent v2-only
torrents, web seeds as a separate guarantee, per-file priorities, streaming, and
upload rate controls. The SHA-1 piece check and DHT/tracker behaviour are
librqbit's (trusted, not formally verified here). Windows behaviour is untested.
