# Image-preview TUI and explicit batch selection

```sh
./dl tui 'FILE_OR_PAGE_URL' -o ./downloads
./dl tui --probe SAVED_PROBE_ID
NO_COLOR=1 ./dl tui 'IMAGE_URL'
./dl preview PROBE_ID
```

The TUI stays in one alternate-screen session. It uses the same Engine, plans,
SQLite state and task IDs as JSON/SDK callers. There is no TUI-specific downloader.

Keys:

- Up/Down or j/k: move through variants or collection entries.
- Enter: expand one collection entry, or build a plan for the current file/variant.
- Space: toggle a collection entry. `a`: explicitly select all displayed entries.
- `d`: build a batch plan for checked entries. Empty selection is an error, not all.
- Enter in the plan screen: confirm and execute. Esc: return without executing.
- `o`: edit output directory. `b`: edit byte cap as a positive integer.
- `u`: explicitly allow unknown sizes. `v`: cycle quality preset.
- Esc during an operation: cancel and wait for checkpoints; stay in the session.
- q/Ctrl+C: cancel active work, restore the terminal, and return a JSON result.

Known and actual bytes share a batch cap. Plans are frozen before execution;
unknown-size files cannot each spend a fresh copy of the batch budget. A failed
batch exposes `batch_id`, and `batch.execute` resumes the same bound tasks.

An external resolver can supply galleries or arbitrary file collections through
`collection.register` with `title` and a nonempty `sources` array. This does not
claim native support for a specific authenticated gallery site. Expansion is lazy
and explicit. `batch.plan {ids,...options}`, `batch.get {id}` and
`batch.execute {id}` are also available without the TUI.

Previews accept PNG/JPEG/GIF/WebP, apply available EXIF orientation, decode only a
still frame, and cache a PNG thumbnail. Input is limited to 8 MiB, dimensions to
8192 per axis and decoded output to 64 MiB before thumbnailing to 320×180. Preview
failure does not prevent an otherwise supported file download. Cache is in the
private data directory; automatic cache eviction is still pending.

Rendering uses ANSI truecolor half-block cells, or monochrome characters with
NO_COLOR/TERM=dumb. Native Kitty/iTerm2/Sixel image protocols are not implemented.
The preview pane is not an external image viewer or a second terminal session.

Tests cover pixel/character rendering, bounded preview fetch/cache behavior,
explicit batch budgets and actual POSIX pseudo-terminal interaction: preview,
plan confirmation, download and exit in one alternate screen, plus plain fallback.
PTY tests reconstruct terminal cell diffs; they are not a visual-design screenshot
review. Windows terminal behavior still needs qualification.
