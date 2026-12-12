# Optional media adapter

The Rust core accepts page URLs and direct files. Supported [native site routes](sites.md)
run first without yt-dlp. Other URLs try native HTTP; a page/manifest response can
invoke an independently installed `yt-dlp` executable. No Python business modules
are imported and no legacy worker is used.

```sh
# Executables on PATH, or explicit trusted executable paths:
export DL_YTDLP=/path/to/yt-dlp
export DL_FFMPEG=/path/to/ffmpeg
./dl doctor
./dl probe 'PAGE_URL'
./dl get 'PAGE_URL' --quality balanced --allow-unknown
./dl download-probe PROBE_ID --variant VARIANT_ID --allow-unknown
./dl expand COLLECTION_PROBE_ID ENTRY_ID
```

- `balanced`: at most 1080p, select a fitting native HTTP format.
- `small`: at most 480p.
- `original`: explicit opt-in to the highest fitting resolution.
- `audio`: original audio track, not implicit MP3 conversion.
- `--variant` selects an exact advertised variant, overriding the preset.
- Known width/height use the shorter display dimension for resolution limits;
  720×1280 is 720p. Unknown/original-only native-site formats require an exact
  variant or `original`, rather than inferring dimensions from requested ratios.
- Metadata estimates are labelled. Actual input track bytes share one budget;
  merged output is also checked, but ffmpeg may transiently write beyond that
  limit before verification. Peak disk usage includes retained input tracks.
- Format IDs are hashed into public IDs. Signed URLs, extractor headers and
  thumbnail URLs are private SQLite documents, never public probe results.
- HTTP tracks use the Rust Range/checkpoint engine, not yt-dlp's downloader.
- Split video/audio are merged with `ffmpeg -c copy`. This does not compress.
- Parent and child tasks share one SQLite store. Cancelling preserves track
  checkpoints. Repeating `resume` validates completed child outputs and resumes
  the same IDs. Input tracks remain in the private state directory for recovery;
  automatic garbage collection is not implemented yet.
- Collections expose at most 200 entries and require explicit selection. Empty
  selection never means download all. Continuation beyond 200 is not implemented.
- Declared DRM and recognized live streams are not silently downloaded. Finite unencrypted HLS media
  playlists are now downloaded natively: each fragment is a regular Rust child
  task, then local TS/fMP4 assembly is remuxed by ffmpeg without re-encoding.
- HLS requires ENDLIST, at most 4096 fragments and a manifest no larger than 2 MiB.
  One non-byte-ranged fMP4 initialization section is supported. Encrypted HLS,
  byte ranges, gaps/discontinuities, live/low-latency streams and DASH are rejected
  explicitly before fragment transfer. Resolve a concrete media playlist, not a
  master playlist. These boundaries are not described as full HLS compliance.
- `transport` distinguishes http/hls/unsupported; `native_http:false` alone does
  not mean unsupported. HLS assembly can temporarily use about three times the
  content size on disk. Fragment and completed-artifact state is retained.
- For CLI merging and HLS assembly, ffmpeg receives only local files and an input format/protocol allowlist, so a
  downloaded playlist cannot silently make ffmpeg fetch additional network URLs.
  This reduces exposure but is not a general subprocess sandbox.
- [Gopeed](gopeed.md) playlist entries and clips use a separate streaming path.
  ffmpeg reads through a temporary loopback service. Clips are re-encoded with
  H.264 and AAC. Interrupted generated streams restart from their beginning.

Subprocesses have bounded JSON/log output, timeouts and cancellation. Unix uses a
fresh process group and kills that group on cancellation; Windows uses taskkill
for descendants, which still needs real Windows qualification. No shell is used.
Extractor configuration is isolated from user-global config. URLs go through stdin;
headers go through an owner-private temporary config, not the command line. Errors
remove source URLs and supplied header values and strip terminal controls.

`dl doctor` checks optional executable versions without installing anything.
Executable paths are trusted local configuration, not accepted from remote
metadata. Do not point them at an untrusted program.

Tests distinguish deterministic extractor fixtures from real executables. The
real ffmpeg integration generates local video/audio, downloads both over fixture
HTTP, merges them and uses ffprobe to verify both tracks. This is not a claim that
all real websites work without account/cookie configuration.

## Caller header scope

Direct HTTP sources still accept per-source authentication headers. The standalone
extractor cannot safely scope caller `--add-headers` to the original origin: those
headers may otherwise reach unrelated hosts visited during extraction. Therefore
only User-Agent, Accept and Accept-Language overrides enter that compatibility
process. Cookie, Authorization, Referer and other caller headers produce the
explicit blocked error `EXTRACTOR_HEADER_SCOPE` instead of being forwarded globally.
Use an external/scoped resolver and register its direct HTTP sources. Supported
native sites have provider-scoped `account.*` operations; for Bilibili and YouTube,
yt-dlp can receive a temporary cookie file scoped to the matching provider.
The optional X adapter can similarly supply X cookies to gallery-dl. Old account stores are never imported automatically.

Native HTTP requests with authentication or other non-public headers refuse
cross-origin redirects (`REDIRECT_REJECTED`); re-resolve the destination rather
than blindly copying credentials to it. HLS child URLs on another origin retain
only public request metadata, dropping custom API keys as well as Cookie and
Authorization. Hop-by-hop/framing headers are owned by the transport, not sources.
