# Public tool interface

This is a tool, not an agent. The ordinary call is `download(url, options)`; the
core handles probing, policy, transfer, optional media merge and completion.
An external agent may use any language, network client or resolver, then provide
`source:{url,name?,headers?}` to the same engine. No custom plugin installation or
internal reasoning loop is required.

Discovery: `dl capabilities`, `dl doctor`, `dl api describe`.
Transport: `dl api call OPERATION --input request.json` or JSON on stdin (`-`).
Library: `dl_core::api::call(&engine, operation, input, cancellation_token)`.
Dedicated site routes and account boundaries are documented in [sites.md](sites.md).
`api describe` includes site/cookie schemas; connections are 1–32 and max_bytes ≥1.

| Operation | Input | Result / effect |
| --- | --- | --- |
| download | url OR source + options | Complete ordinary download, or structured failure |
| media.discover | url | Explicit public HTML and rendered-page discovery. Returns a saved collection with file choices. |
| probe / source.register | url OR source | Public metadata; source and credentials remain private |
| pan.list | url, optional password and parent | List one cloud share directory |
| pan.folder | share, optional include, exclude, dry_run, plan_only, allow_save, destination, options | Recursively select files and preserve relative paths under one batch budget |
| pan.resolve / pan.download | share, file_id, optional allow_save, destination, options | Resolve a file into a saved probe or complete its native task. See [cloud guide](cloud.md) |
| source.refresh | id | Refresh a bound cloud file or a selected HTTP media variant |
| source.replace | id, source | Validate a replacement URL for an unfinished HTTP task |
| account.list / account.use | site, account for use | List Quark profiles or select one for new tasks |
| account.check | site, optional account | Verify a supported login and request membership details |
| account.login / account.status | site, optional Quark account | Terminal QR/browser commands, official URL and redacted local state |
| account.import | site, cookies | Atomically replace a provider-scoped cookie snapshot |
| account.clear | site | Logical local cookie removal, not remote logout or secure erasure |
| expand | id (collection probe), entry | Probe one selected child, never all implicitly |
| plan / validate | id (probe) + options | Check policy and persist a frozen plan; no payload transfer |
| plan.get | id (plan) | Read selected options and bound task ID |
| execute | id (plan) | Execute/resume the same task; repeated execute is idempotent |
| download_probe | id (probe) + options | Convenience direct execution without a saved plan |
| resume | id (task) | Recover same persisted task |
| task / tasks | id / empty object | Task snapshots; completed is distinct from queued |
| progress | id (task) | Durable segment bytes, including existing media children |
| probe.get / preview | id (probe) | Public metadata / bounded local thumbnail |
| collection.register | title, sources[] | Register an externally resolved gallery or file collection |
| batch.plan | ids[] + options | Explicit nonempty selection under shared budget |
| batch.get / batch.execute | id (batch) | Inspect / execute or resume the same selection |
| doctor | empty object | OS/architecture and optional executable availability |
| job.run | id (job) | Explicitly attempt only this queued job under the worker lease |
| jobs.recover | empty object | Mark abandoned running snapshots interrupted under the worker lease; no execution |
| workspace.init | path | Create a new directory containing SDK, docs and examples |

Options: `output` (directory), `max_bytes` (default 1 GiB), `connections` (1..32),
`allow_unknown` (default false), `quality` (balanced/small/original/audio),
`variant` (exact public ID). Unknown fields and multiple JSON objects are rejected.

A successful envelope has `schema_version`, `status` and `data`. A business error
has `status:failed|blocked` and `error` with `code`, `stage`, `message`, redacted
`cause_chain`, attempted components, recoverable `task_id`/`probe_id`/`batch_id` and docs.
Exit codes: 0 success, 3 blocked, 1 failed, 130 cancelled. CLI syntax errors use 2.
The everyday commands `dl URL`, `dl get`, `dl resume`, `dl tasks` and `dl doctor`
print human text unless `--json` is given; scripts should always pass `--json` to
them (or use `dl api call`). Desktop installation also has human output. Use `--json` for machine-readable results. `job.run` reports a
job snapshot: inspect its status/result, not just the process exit code.

`NEEDS_EXTRACTOR` / `DEPENDENCY_MISSING`: inspect doctor, configure a trusted
executable, or resolve a direct HTTP source externally. Desktop launchers provision dependencies. For explicit CLI installation use `dl gopeed dependencies --media-only`. Download and doctor operations never install software.
`SIZE_UNKNOWN`: explicitly allow unknown size while keeping a finite runtime cap.
`BUDGET_EXCEEDED`: choose another advertised variant or deliberately increase cap.
`SOURCE_CHANGED`: do not append incompatible bytes; create a new probe/task.
`OUTPUT_EXISTS`: choose a different output directory; do not delete user files.
`ARTIFACT_CHANGED`: previously completed local output no longer matches its hash.
`SELECTION_REQUIRED`: select a child/variant, not an implicit all-selection.
`UNSUPPORTED_TRANSPORT`: inspect capabilities and use an external resolver; do not
claim the operation succeeded just because a task/probe was created.

A plan freezes its selected variant and absolute output directory. Task binding is
saved before network payload transfer, so repeated execute reuses the same task.
A crash between task allocation and binding may leave an unused queued record;
it cannot cause duplicate completed transfers. Final artifacts are checked on
repeat execution. Ordinary repeated download(url) calls intentionally create new
tasks, with existing-file protection; use plan/execute for request idempotency.

## External-agent workspace

`dl workspace init NEW_DIRECTORY` refuses an existing directory. It creates
`environment.json`, `AGENTS.md`, `sdk/downloader.py`, docs, an example tool and
empty tests/plans/artifacts/logs directories. It copies no accounts or state DB.
The manifest records the executable and shared data directory, not secrets.

Python SDK (optional for the caller, not a Rust runtime dependency):

```python
from downloader import Client, DownloadError
client = Client.from_workspace(".")
try:
    task = client.download("https://example.org/file.zip", output="./artifacts")
except DownloadError as error:
    print(error.error["code"], error.error.get("task_id"))
# Or generic access to any operation:
probe = client.call("source.register", source={"url":"https://example.org/file.zip"})
```

Do not log source URLs or headers. This local API is not a security sandbox;
network targets, credentials and filesystem destinations still require user
permission from the external host. Generated workspaces do not run themselves.

### Explicit source recovery

For a cloud task, `source.refresh {"id":"TASK_ID"}` resolves the same bound file
without authorizing another cloud save. Existing Quark tasks retain their account
binding. A changed identity stops recovery. See the [cloud guide](cloud.md).

For media, `source.refresh {"id":"MEDIA_TASK_ID"}` (CLI `dl refresh ID`) re-extracts the exact
selected direct-HTTP media format, validates existing child sources and atomically
updates private recipes. It does not transfer payloads or resume automatically.
Follow with `resume`. No silent quality or format substitution occurs.

`source.replace {"id":"HTTP_TASK_ID","source":{"url":"NEW_SIGNED_URL","headers":{}}}`
lets an external resolver replace an unfinished native task's source. Its output
path, task/child IDs and byte checkpoints remain unchanged. It also works on a
native fragment child when an external resolver knows its new URL.

Both operations retain origin/path/non-signature query identity and compare size,
range support and validators. Retained bytes require an unchanged **strong ETag**.
Only a bounded list of recognized signature/expiry query parameters may change.
Changed resource identity/validators or missing strong validators require a new
task, not blind append. HTTP validators are server assertions, not cryptographic
source authenticity. Refreshing a whole HLS playlist is deliberately unsupported.

Unix CLI SIGTERM follows the same checkpoint/cancellation path as Ctrl-C. The
Python SDK timeout still raises `subprocess.TimeoutExpired` after asking the CLI
to stop; query `tasks`/`progress` to recover its persisted task ID. Windows uses
Ctrl-Break where a console is available, with a bounded force-tree fallback; this
path and Windows ACLs need real-platform qualification.

Optional durable jobs are documented in [jobs.md](jobs.md). `job.submit` is only
an acknowledgement: no worker starts automatically and queued is not completed.
The Python SDK's generic operation name is positional-only, so payload keys such
as `operation` remain available to `job.submit` without parameter collisions.

### Event journal and concurrent metadata

`events {"after":0,"limit":100}` / `dl events --after 0` returns a durable cursor
and redacted `{seq,kind,id,status}` entries. Task transitions and job state/binding
changes are committed in the same SQLite transaction as their events. Use the
returned cursor for the next page; the maximum page is 1000. Byte progress remains
in `progress`; this is a queryable journal, not a push stream. Old records are not
backfilled when upgrading, and cursors belong to one data directory.

Probe/expand/new plan/collection registration and preview caching do not need the
transfer writer lease. They remain available during a worker download. Actual
transfer, resume and source replacement still require that lease. Media progress
reports no total until all expected inputs have child records; an early completed
fragment is not presented as 100% of an unexpanded input set.

For Quark, account.list returns only aliases, the active flag, stored cookie count and last checked member type. Use account.use with site and account to change the default, and account.check to verify the chosen alias with the provider. account.login/status/import/clear accept an optional account alias. account.login describes the matching CLI command; it does not initiate a browser session. Removing the active alias selects the first remaining alias in name order. No account cookie values are exported.

`account.check` supports Quark, Baidu, 123, Bilibili, Instagram and Yuanbao. The member type is returned only when the provider supplies it. Other sites expose local session counts via `account.status`.
