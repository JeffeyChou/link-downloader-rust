# Formal checks: claims, executable gates and limits

Critical decisions should have explicit invariants and executable formal checks,
not a claim of correctness based on how many examples pass. The downloader does
not run a solver at runtime. The verification tools are developer requirements,
never silently installed by `dl`.

Run from the repository root with existing Z3, rustfmt and Python:

```sh
python3 verification/check.py
```

Any solver `sat` for a safety obligation, `unknown`, timeout, missing tool,
compiler error, generated-code drift or malformed checker result fails the gate.
The deliberately weakened negative controls instead require `sat`. A successful
report is written to `verification/last-report.json`, including checked-source
hashes. An old report is not evidence for changed sources: rerun the command.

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

The small expression translator, Rust compiler, rustfmt, solver, checker
and stated environmental assumptions are trusted. Solver UNSAT results are not
independently checked proof certificates here. The generator and solver have no
access to account cookies, download URLs or private acceptance state.

This is **not formal verification of the whole downloader**. Important remaining
work includes a transaction/crash model for durable bindings and checkpoints,
proofs of aggregate batch accounting and resource-identity replacement, OS/filesystem
publication semantics, cross-process cancellation, parser bounds and credential
scope. Neither model checking nor unit tests establish real-provider availability,
remote-source authenticity, decoder correctness or cross-platform behavior.

BitTorrent transfers (docs/torrent.md) are outside the SMT scope. Their
integrity rests on librqbit's SHA-1 piece verification and info-hash identity,
which are trusted here; the selected-byte budget uses the overflow-checked
metainfo total. Offline loopback integration tests check the wiring.

Existing regressions remain, as required by project rules. They check
implementation wiring, not substitutes for the formal claims.

The finite control model of the former terminal workbench was removed together
with the workbench (2026-12-09). The CLI is a thin, non-interactive front end over
the same core operations; it adds no queue or confirmation state of its own.
