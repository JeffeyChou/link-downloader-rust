# Durable jobs

The optional worker is a deterministic queue runner, not an agent. Ordinary
`download` stays synchronous and self-contained. Nothing starts automatically.

```sh
printf '%s' '{"url":"https://example.org/file.zip","output":"./downloads"}' \
  | ./dl jobs submit download --request-key my-request
./dl worker --once                 # attempt one queued job, then exit
./dl jobs get JOB_ID
./dl jobs list --limit 20
./dl jobs cancel JOB_ID
./dl jobs retry JOB_ID
./dl worker                        # explicit foreground worker; stop with Ctrl-C
```

A background worker can be started with `dl worker start`. Check it with
`dl worker status` and request graceful cancellation with `dl worker stop`.
The stop request names the running instance. An old request cannot stop a
subsequent worker. The cloud TUI uses this same queue and worker.

API operations: `job.submit {operation,input,request_key?}`, `job.get {id}`,
`jobs {limit?}`, `job.cancel {id}`, `job.retry {id}`, `job.run {id}`,
`jobs.recover {}`. `job.run` attempts only the selected queued job under the same
worker lease; it never consumes an unrelated pending job. `jobs.recover` obtains
that lease and marks stale running snapshots interrupted, without execution. Enqueueable operations are
`download`, `download_probe`, `execute`, `resume`, `batch.execute`. The Python SDK
adds submit/job/cancel_job/retry_job; its generic call remains available.

## State and recovery

- Private inputs stay in the existing SQLite. Public job snapshots never contain
  source URLs, headers or request keys. Job lists omit full results; get one job
  to read its result. The input bound is 256 KiB, list bound 100, pending bound 1000.
- The worker owns a separate OS lease. Queue insertion/cancel can happen while a
  transfer holds the existing transfer writer lease. Only one worker runs per home.
- A queued download persists its probe and frozen plan before executing that plan.
  Crash/retry uses the durable plan binding, never a fresh payload download.
- Missing output defaults to a private per-job directory under DL_HOME/jobs.
  Explicit relative output is anchored at submission, not the worker's cwd.
- Request keys are transactional. Reusing one with different inputs fails with
  IDEMPOTENCY_CONFLICT; submitting/retrying a completed job does not run it again.
- Cancelling queued jobs performs no network work. Active cancellation is requested
  and checkpointed; completed work can win a race with the cancellation request.
- On worker restart or explicit recovery, abandoned running jobs become interrupted,
  not automatically replayed.
  Explicit retry retains plan/task bindings, selection and budgets. Failed jobs do
  not spin. If another direct CLI owns the transfer lease, the job can become BUSY
  and needs explicit retry after that operation finishes.
- Shutdown checkpoints active work. `--once` reports one **attempt**, not a guarantee
  of job success; inspect `status`/`result`. Idle worker shutdown exits normally.
- `job.get` is a historical snapshot. Use task resume to verify an already-completed
  artifact again. There is no automatic deletion of job results, sources or files.

`job.run` lets an external caller run exactly one approved queued job under the
same worker lease; `jobs.recover` marks abandoned running jobs interrupted without
executing them.

This is CLI/library queue support. It does not claim an HTTP service, Gopeed
integration, hard-crash descendant cleanup or real Windows qualification.
