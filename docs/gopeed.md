# Gopeed front end

[Gopeed](https://gopeed.com) can be used as a graphical front end for dl. The
`gopeed/dl-bridge` extension sends links that Gopeed does not understand to a
local `dl serve` process. dl resolves each link into direct HTTP requests,
Gopeed downloads them with its own engine, and dl merges separate video and
audio tracks once both have finished.

```
Gopeed ──onResolve──▶ dl serve /v1/gopeed/resolve   (probe, choose quality)
   │  ◀── Resource: files with url + public headers
   ├─ downloads each file as its own Gopeed task
   └──onDone (label dl_merge)──▶ dl serve /v1/gopeed/done  (ffmpeg stream copy)
```

## Setup

1. Start the bridge and leave it running:

   ```sh
   ./dl serve            # listens on 127.0.0.1:9631
   ```

   It prints the address and a bearer token. The token is created once and
   stored with mode 0600 in the dl state directory (`serve-token`).
2. In Gopeed, open Extensions, choose install from folder (developer mode),
   and pick `gopeed/dl-bridge` from this checkout.
3. Open the extension's settings and paste the token. Optional settings:
   quality (balanced ≤1080p, small ≤480p, original, audio) and whether to keep
   the separate track files after merging.
4. Paste a supported link into Gopeed as usual.

## What goes through dl

The extension matches YouTube, Bilibili, public Telegram posts (`t.me`),
Douyin, Xiaohongshu/Rednote and WeChat Channels links.

| Source | Gopeed receives |
| --- | --- |
| Video with a single HTTP format | one file |
| Video with separate video and audio | two files (`name.track0.mp4`, `name.track1.m4a`), merged into `name.mp4` by dl afterwards |
| Telegram album, Xiaohongshu gallery | one file per item; pick items in Gopeed's file list |
| Plain direct link | one file (Gopeed already does this natively) |

Gopeed creates one task per file. dl merges after both track tasks report
`onDone`, in the folder they were saved to. The merged file never overwrites an
existing file (`OUTPUT_EXISTS` in the `dl serve` log, parts are kept).

## Not supported through Gopeed

These fail with a message in Gopeed. Download them with `./dl <link>` instead.

- **Streaming-only formats (HLS/DASH)**: Gopeed fetches plain HTTP files only.
- **Playlists**: send each video's own link.
- **Sources that need cookies or other credentials** (`COOKIE_SCOPE`). The
  bridge only hands out public headers (User-Agent, Accept, Accept-Language,
  Sec-Fetch-*, Cache-Control, Referer, Origin) and refuses a source that needs
  any other header, so imported site cookies and authorization headers never
  leave dl.
- **Torrents**: Gopeed downloads magnets and `.torrent` files natively, and
  the extension does not match them.

Other limits:

- Media URLs are signed and expire (YouTube after roughly six hours). A Gopeed
  task that resumes after expiry fails; resolve the link again.
- Track sizes are often unknown until Gopeed starts the transfer, so the byte
  budget only applies to sizes dl knows when it resolves the link.
- If Gopeed has a **custom proxy** set, its extension requests also use it, and
  the bridge on 127.0.0.1 is unreachable. Use no proxy or the system proxy
  (which normally bypasses localhost).
- The merge runs in the `dl serve` process. Its result is printed in the
  `dl serve` output, not shown in Gopeed.
- When another extension resolved the same link earlier in Gopeed's extension
  order and dl fails, that extension's result is kept.

## Bridge API

`dl serve [--port N]` binds 127.0.0.1 only. Every request needs
`Host: 127.0.0.1:<port>` or `localhost:<port>`, which blocks DNS rebinding.
Every route except `/v1/health` also needs `Authorization: Bearer <token>`.
Request bodies with unknown fields are rejected.

| Route | Body | Result |
| --- | --- | --- |
| `GET /v1/health` | none | `{"ok":true,...}` |
| `POST /v1/gopeed/resolve` | `{"url", "quality"?, "max_bytes"?, "allow_unknown"?, "keep_tracks"?}` | `{"resource": <Gopeed Resource>, "notes": [...]}` or `{"error": <Fault>}` |
| `POST /v1/gopeed/done` | `{"merge": "<id>", "path": "<finished file>"}` | `202`; merge runs in the background |

`done` only accepts the exact part file names its merge plan created, refuses
symbolic links and parts in different folders, and stages the merge in a
hidden file before publishing it with a non-overwriting hard link.

The resource sent to Gopeed contains signed media URLs. It goes only to the
local caller holding the token, and dl does not log it.
