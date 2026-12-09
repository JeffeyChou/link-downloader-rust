# Persistent terminal workbench

```sh
./dl                              # empty workbench, explicitly saved TUI defaults
./dl tui                          # empty workbench, normal CLI defaults
./dl tui 'FILE_OR_PAGE_URL' -o ./downloads
./dl tui --probe SAVED_PROBE_ID
NO_COLOR=1 ./dl tui 'IMAGE_URL'
```

This is a full-screen Ratatui application with a persistent input area, source
cards, previews, queue, history, accounts and settings. It is not a sequence of
CLI prompts, and it is not a model/chat agent. Commands have deterministic
meanings. CLI/JSON/SDK calls remain available and share the same Rust engine,
SQLite, plans, jobs and artifacts.

## Basic flow

1. Paste one link and press Enter. With an initial CLI URL this happens on entry.
2. Up/Down or j/k selects a format or entry. Enter expands an entry or creates a
   plan; it does **not** start downloading on the first selection.
3. Review the frozen plan and press Enter to confirm. The workbench submits its
   batch to the durable queue and runs only that explicitly approved job.
4. Press `n` to enter another link while the previous download runs. Metadata and
   planning remain available. Confirmed jobs execute sequentially, each using the
   core's normal connection/quality/content-budget policy.

Space toggles a collection entry; `a` explicitly selects all displayed entries;
`d` plans the checked entries. Empty selection never means all. Enter executes
only a reviewed plan or recovery confirmation. Settings changes and navigating
away invalidate the current confirmation, not already-queued jobs. A plan still
being prepared when you leave is discarded on arrival; it cannot reopen a hidden
confirmation on another page.

Input accepts Unicode and bracketed paste, is limited to 8 KiB, and never submits
pasted commands automatically. Raw links are not retained in the activity log or
exit JSON; URL query/fragment and userinfo are masked in the input display.
Use one link per submission. Press Esc to leave input, or F1–F6 to change focus.

## Pages and keys

| Key | Page | Actions |
| --- | --- | --- |
| F1 | Download | Preview, format/entry selection, frozen confirmation |
| F2 | Queue | Up/Down; `r` or Enter confirms run/retry; `c` cancels selected job |
| F3 | History | Output/artifact details; `r` or Enter confirms resume/verification; `f` refreshes source |
| F4 | Accounts | Native-site counts; `l` login instructions; `i` import file; `x` confirms local clear |
| F5 | Settings | `o` output, `b` byte cap, `c` connections, `v` quality, `u` unknown-size opt-in |
| F6 | Help | Exact commands and recovery rules |

`/` focuses command input, `n` focuses a new link. Esc leaves input, discards a
confirmation, cancels active metadata/transfer work, or returns to a collection.
`q` outside input or Ctrl+C closes the application after cancellation/checkpoints.
Status snapshots use durable bytes, not guessed live network bandwidth or ETA.

## Commands

- `/new`, `/jobs` (alias `/tasks`), `/history`, `/accounts`, `/settings`, `/help`.
- `/retry JOB_ID`: review and confirm a saved job. Retains its original bindings
  and budget. Abandoned running snapshots can be recovered only after acquiring
  the worker lease; a live worker is never treated as abandoned.
- `/resume TASK_ID`: review and confirm recovery/verification of that same task.
- `/cancel [JOB_ID]`: request cancellation; never delete retained partials.
- `/refresh TASK_ID`: explicitly validate a replacement source, without payload
  execution. Cancel/finish this workbench's active download first. Resume later.
- `/login SITE`: show the official URL and instructions; no browser opens.
- `/import SITE`: enter a **regular JSON file path**, not cookie values or stdin.
  This replaces only the selected provider's snapshot. No automatic profile import.
- `/clear SITE`: confirm logical local session removal, not secure erasure/logout.
- `/save-settings`: persist validated TUI defaults in private SQLite, with an
  absolute output directory and no per-resource variant ID.
- `/load-settings`: explicitly load them and invalidate the current confirmation.
- `/doctor`: check optional executables without installing them. `/quit`: close.

Sites on the account page are `douyin`, `xiaohongshu`, `wechat` (Yuanbao). Cookie
counts do not prove remote login. These sessions never become global yt-dlp/CDN
cookies. Native YouTube/Bilibili account management is not added by this UI.

Plain `dl` loads saved defaults. Explicit `dl tui ...` uses its own CLI defaults
and flags; `/load-settings` is optional. Regular `get` and JSON download options
are unaffected by saved TUI preferences. Settings API: `settings.get` and
`settings.set`. The workbench runs at most one payload job and queues at most 64
locally approved jobs; the core's durable queue has its own limit.

## Exit, restart and concurrent tools

Closing checkpoints this session's active job and leaves unstarted jobs queued.
No hidden worker continues after this TUI exits. A separately user-started worker
is independent and may consume approved durable jobs. Opening/reopening the TUI
never executes existing jobs automatically: select them explicitly in Queue.
Completed job retry is a no-op; History resume verifies completed artifacts.
Normal exit JSON reports `status:closed`, `last_completed_result` (possibly null),
`queued_in_session` and `queued_job_ids`. It does not label the entire session
completed merely because one batch finished. Errors/cancellation still use the
ordinary structured error envelope.

The UI uses `Engine::run_job` / API `job.run` to execute one selected job, not a
worker that opportunistically consumes unrelated queued work. It shares the
worker and transfer leases with CLI/SDK callers. BUSY is explicit; there is no
silent background retry loop.

## Preview and verification boundaries

Previews accept PNG/JPEG/GIF/WebP, apply available EXIF orientation and decode one
still frame. Limits remain 8 MiB input, 8192 dimensions and 64 MiB decoded data,
then a 320×180 thumbnail. Preview failure does not block a supported download.
Rendering is ANSI half-block truecolor or NO_COLOR/TERM=dumb characters. Native
Kitty/iTerm2/Sixel protocols, video playback and cache eviction remain unimplemented.

The production admission/cancellation machine is exhaustively model-checked and
transfer predicates have all-u64 SMT obligations. See [formal-checks.md](formal-checks.md)
for exact claims and unproved boundaries. Real POSIX PTY checks exercise the
frontend/core connection, including sequential links and queue restart. These are
not a claim of pixel-identical OpenCode UI, a complete visual-design audit or real
Windows terminal qualification.
