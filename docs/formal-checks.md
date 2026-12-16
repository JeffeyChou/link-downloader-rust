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

## All-input transfer arithmetic and whole-file response guards

`verification/predicates.py` defines a restricted expression language. Its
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
wraparound cannot masquerade as a valid small write. The fifteen checks cover the following properties.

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
7. Every admitted Baidu request advances the offset, stays inside its original
   segment and fits the per-request limit, including at the u64 boundary.
8. The guard before either provider's cloud save requires explicit consent, a
   positive content budget and a selected file size within that budget.
9. A new bridge block can be committed only while the previous block count is below the total. Admitting the last missing block requires successful verification.
10. Incompatible Quark identities cannot reuse a profile generation.
11. The requested bridge byte slice fits inside the fetched block.
12. Admitting another upstream read keeps the count within the configured limit and the absolute ceiling of 16.
13. A package passed to extraction or publication must have a matching digest and a length in 1..=268435456 bytes. The checker treats the digest comparison as an input. It trusts SHA-256, the reviewed pins, the TLS and GitHub release metadata for updates, and the user's private installation directory. It cannot certify upstream software or OS installer behavior.
14. A waiter observed as cancelled cannot acquire an upstream permit, even when capacity is free.
15. A live waiter with fewer active reads than the configured limit (at most 16) passes the admission predicate.

MEGA CTR starts at the already-checked absolute byte position. The transform
operates on a mutable slice of the same length. Finalization repeats the MAC
check after restart before linking the plaintext into place. The AES
implementation, interpretation of provider keys, private database, filesystem
ownership and provider API results lie outside the SMT proof. An independent
OpenSSL vector and a loopback transfer with a corrupted payload exercise this
boundary. Worker generation and service-lease identity are also outside the
arithmetic proof.

The production transfer calls these guards before writing chunks/accepting a
whole response. The runner also checks those call sites structurally; that is a
maintenance guard, **not** a whole-program proof of the caller. Validator,
Content-Range, response-length and final-size checks remain in place.

Four mutation controls remove overflow protection, the retained-byte condition, the package digest check and the waiter cancellation check.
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
with the workbench (2026-12-09). The current cloud TUI keeps selection and confirmation in the frontend and submits to the same Rust queue.


The bridge stores a bitmap-equivalent set of block indexes and their digests in private SQLite. One file lease serializes cache mutation. A new block is within the selected file, written and synced before its index is committed. For the last missing index the adapter completes the provider MAC/checksum first. An interrupted operation leaves the index missing. Releasing a completed cache preserves the verified block hashes for independent retries. The proof models the admission predicate; correctness of index construction, origin protocols, hash functions, OS locks, trusted local storage, and Gopeed writing the accepted bytes remain implementation assumptions. An out-of-order two-block regression exercises success, corruption, reopening state and post-release reads.

The Quark profile generation guard reuses a generation only when both identified subjects agree, or when a comparable subject is unavailable and the primary login grant matches. Z3 exhausts these Boolean combinations. The invariant relies on trusted provider identity and atomic SQLite profile/cookie updates. Explicitly bound tasks refresh by generation; legacy Quark bindings must match the original private source grant to the migrated default. Tests switch profiles across database connections and remove/replace accounts.


The upstream admission guard proves that granting one new request keeps the count within the current limit of at most 16. Lowering the limit drains existing reads without admitting additional ones. The bridge slice predicate proves the requested sub-slice fits its bounded block for all u64 offsets and sizes. A stripe lease spans the upstream read. Independent stripes can fetch concurrently, with cache mutation serialized under a second lease after reloading the committed bitmap. Final verification holds that lease even if the response consumer disconnects. The throughput estimator and OS scheduling are outside the proof.

The cancellation input is sampled while holding the per-file rate lock. A disconnect after that sample may leave one admitted attempt per permit. Each worker keeps its stripe through validation and commit. The worker can finish the bounded request for up to 90 seconds after disconnect. The service shutdown token still cancels network I/O. Every retry needs fresh admission. The SMT checks assume the cancellation input reflects the token at the sample. They do not model scheduling, timer delivery, HTTP teardown, eventual progress or fairness. A loopback test drops a reader during an incomplete response, checks that a reconnect obtains the validated bytes without another upstream response, and exercises shutdown during a read.
