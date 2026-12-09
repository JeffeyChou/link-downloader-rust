# Formal checks: claims, executable gates and limits

Critical decisions should have explicit invariants and executable formal checks,
not a claim of correctness based on how many examples pass. The downloader does
not run a solver at runtime. The verification tools are developer requirements,
never silently installed by `dl`.

Run from the repository root with existing Z3, rustc, rustfmt and Python:

```sh
python3 verification/check.py
```

Any solver `sat` for a safety obligation, `unknown`, timeout, missing tool,
compiler error, generated-code drift or malformed checker result fails the gate.
The deliberately weakened negative controls instead require `sat`. A successful
report is written to `verification/last-report.json`, including checked-source
hashes. An old report is not evidence for changed sources: rerun the command.

## Production TUI control machine

`crates/dl-cli/src/tui/control.rs` is the actual reducer used by the workbench.
The checker compiles that same Rust file, not a separately reimplemented model.
State fields are private: callers can read them but can change them only through
reducer actions. The initial state comes from `Default`.

The state is a finite product of metadata phase, transfer phase, shutdown flag
and 0–64 locally approved pending jobs. Breadth-first exploration runs until no
new reachable state exists, over every action at every state. There is no trace
length cutoff. The current model has **2,270 states and 43,130 transitions**, with
14 checked properties.
The number is an exhaustive closure result for this model, not a sampling target.

The checked properties include:

- Only explicit confirmation of a ready action grants submission authorization.
- Successful submission grants one queue credit; starting/dropping consumes one.
  Credits cannot appear without the submission/confirmation path.
- Only an idle transfer with a prior credit can start; start and cancellation
  effects cannot be emitted together.
- Queue admission cannot exceed the production limit of 64 pending jobs.
- Cancellation remains stopping until completion is acknowledged.
- Closing is irreversible and forbids new resolve/plan/submit/start effects.
- Changing settings, backing out or navigating away invalidates a ready confirmation.
- A context change while planning moves into a discard-pending state. A late plan
  acknowledgement cannot resurrect confirmation, even if the user navigates back.
- Under the assumption that already-started operations acknowledge completion,
  closing drains without executing pending jobs. This is conditional liveness,
  not a proof that an arbitrary external process or disk will respond.

The model abstracts URL/ID strings, SQLite and operation bodies. It does **not**
prove that a particular job ID is wired to a particular UI row or that a frozen
plan is persisted atomically. Those boundaries still need code review and actual
PTY/core integration. The core worker lease is an additional execution barrier.
The model covers this TUI's worker, not workers separately started by the user.

## All-input transfer arithmetic and whole-file response guards

`verification/predicates.py` defines a restricted expression language. Its two
expressions generate both production Rust (`crates/dl-core/src/safety.rs`) and
SMT bit-vector formulas. The checker rejects drift in the committed Rust output.
Regeneration is an explicit developer action:

```sh
python3 verification/predicates.py --write
cargo fmt --all
python3 verification/check.py
```

Z3 checks every possible unsigned 64-bit parameter and Boolean flag, not a list
of example sizes. Arithmetic specifications use widened 66-bit sums, so modular
wraparound cannot masquerade as a valid small write. Six obligations establish:

1. An admitted chunk does not overflow, exceed the content cap, or cross a known
   segment end.
2. A mathematically fitting chunk is admitted (the guard does not just reject
   every input to satisfy safety).
3. Rust short-circuit evaluation prevents overflow in the guard itself, including
   inputs that are ultimately rejected.
4. Checkpoint byte accumulation cannot overflow assuming its existing invariant
   `since_checkpoint <= done`.
5. A full HTTP 200 exception never admits a nonzero starting offset or retained
   byte count.
6. That exception requires status 200, the first segment, a known size and a
   segment covering the whole resource.

The production transfer calls these guards before writing chunks/accepting a
whole response. The runner also checks those call sites structurally; that is a
maintenance guard, **not** a whole-program proof of the caller. Validator,
Content-Range, response-length and final-size checks remain in place.

Two mutation controls remove overflow protection and the retained-byte condition.
The solver must find a counterexample for each. This demonstrates that these
obligations distinguish unsafe predicates instead of passing vacuously.

## Trusted base and remaining obligations

The small expression translator, Rust compiler, solver, checker, initial state
and stated environmental assumptions are trusted. Solver UNSAT results are not
independently checked proof certificates here. The generator and solver have no
access to account cookies, download URLs or private acceptance state.

This is **not formal verification of the whole downloader**. Important remaining
work includes a transaction/crash model for durable bindings and checkpoints,
proofs of aggregate batch accounting and resource-identity replacement, OS/filesystem
publication semantics, cross-process cancellation, parser bounds and credential
scope. Neither model checking nor unit tests establish real-provider availability,
remote-source authenticity, decoder correctness or cross-platform behavior.

Existing regressions remain, as required by project rules. New PTY integrations
exercise repeated link entry, selective durable-job execution, cancellation and
restart, file-based scoped session import, and explicit confirmation. These are
checks of implementation/model wiring, not substitutes for the formal claims.
