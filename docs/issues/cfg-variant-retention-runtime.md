# Native variant retention repeats dependency walks and serialization

Status: diagnostic draft. A bounded Salsa-only reduction reproduces quadratic
retention work. Phase instrumentation attributes the integration delay primarily
to repeated scalar dependency capture, with additional snapshot capture cost.
Observed at Cordial `f3297bcb`, with the locked Salsa `757c9e037a` and
rust-analyzer `36c3e15f09` revisions. Neighboring working trees may contain
newer changes; these observations concern the locked dependencies.

## Observed behavior

`tests/cfg_contexts.rs::compatible_requests_share_contexts_and_exclusive_ones_never_do`
loads a Cargo package containing four empty gated functions and performs a full
semantic projection. It combines independent feature requests and separates
two verifier requests that would declare the same function name.

An initial run exceeded twelve minutes and ultimately exited with SIGKILL;
the log alone does not establish why it was killed. It never reached its
assertions. This is a pathological runtime, not a passing check or a useful
minimal reproduction.

Diagnostic reruns used a 60-second runtime cutoff and the existing test
memory limit. They reached the first split context and timed out. One run
enabled the existing segment, context, eviction, and slot tracing events:

- Loading took about 0.8 seconds.
- The merged four-request context was identified as conflicting and split.
- Entering the first split context took about 1.2 milliseconds.
- Harvesting its two active functions took about 2.52 seconds, executing
  125,107 queries, including many standard-library implementation queries.
- Observability merging and further gate discovery completed in milliseconds.
- The `end/declared_keys` and `end/finish_context` segments completed.
- No subsequent slot report or completed-context event appeared before the
  runtime cutoff terminated the test.

In `SourceDatabase::end_context`
(`src/loader/database/contexts/flip.rs`), the next operation after the completed
`finish_context` segment is `attach_db(... keep_variants(...))`; the slot report
follows it. This isolates the stalled interval to that call boundary. The
successful path's retention ordering was also present immediately before
`f3297bcb`.

A subsequent run enabled `salsa::variants=debug`. Retention kept Cordial's
query variants, then 35,095 `AttrFlags::query_` variants. The next summary,
for 320 `Body::of_` variants, appeared 37.19 seconds later. Retention is making
progress, but a completed ingredient can take tens of seconds; a permanent
wait has not been demonstrated.

A final diagnostic run instrumented an ignored copy of the exact locked Salsa
source. `Body::of_` retention took 43.00 seconds and kept all 320 variants.
Individual scalar-dependency walks commonly took 120–200 ms, while contribution
snapshot captures took roughly 30–70 ms. The first captured output chunk alone
contains 167 scalar walks totaling 24.95 seconds. These are measurements of the
whole scalar-dependency phase, including traversal and fingerprinting, rather
than a serialization-only profile. The next ingredient, `Body::with_source_map_`,
began similarly expensive walks before the 60-second cutoff terminated the test
with SIGTERM. Contributor capture, verification, output capture, and written-handle
capture did not dominate the recorded body phases. Instrumentation affects timing;
the unmodified 37.19-second interval is the independent baseline.

## Investigation and reduction

The four-function Cargo fixture is small source text, but it loads the sysroot
and performs enough semantic work to populate a large native query graph.
Keep this as an integration scenario; do not describe it as an engine-level
minimal reproduction or increase its timeout as a repair.

An in-memory RA control, without Cargo, a sysroot, or projection, queries and
retains empty function bodies. Its retention times were 0.78 ms for one body,
2.09 ms for eight, and 8.05 ms for 32. Empty bodies alone do not reproduce the
integration runtime.

A Salsa-only reduction uses persisted inputs, one native query per input,
and one persisted tracked output created by each query. An accumulator type
is registered but never emits a value. The inputs form a chain. A custom
serializer on each input value counts serialization calls made during
`keep_variants`, after all queries have already run:

The retained [standalone package](../../tests/repros/variant-retention/README.md)
compares a chain with a star sharing one leaf. Its only dependencies are Salsa
and Serde; it does not compile or link Cordial or RA. Run it independently:

```sh
cargo test --manifest-path tests/repros/variant-retention/Cargo.toml --config target/cfg-diagnostic.toml --locked --test work -- --exact native_variant_retention_scaling --ignored --nocapture
```

The local diagnostic runner configuration applies the existing test limit and
a 60-second execution cutoff. It is an ignored local file, not a required
repository configuration. Outside this checkout, use the usual test runner
configuration in its place. The measurement is ignored by default and records
work rather than turning the current runtime into an accepted threshold.

| Nodes | Star serializer calls | Chain serializer calls | Chain retention time |
| --- | --- | --- | --- |
| 16 | 124 | 544 | 8.44 ms |
| 32 | 252 | 2,112 | 39.24 ms |
| 64 | 508 | 8,320 | 168.99 ms |
| 128 | 1,020 | 33,024 | 558.41 ms |
| 256 | 2,044 | 131,584 | 2,149.53 ms |

All ten cases completed in 3.07 seconds, excluding compilation. The measurement
also verifies that every native query variant was kept. Star call counts follow
`8 * n - 4`, while chain counts follow `2 * n * (n + 1)`: equal numbers of retained
variants have linear versus quadratic serialization work as their shape changes.
The work count is the useful comparison across builds; an earlier run had
identical counts with different timings.
This reproduces amplification without RA queries, a loaded Cargo project,
sysroot, cfg planning, or saving/loading a database. Combined with the integration
phase trace, it identifies repeated retention dependency capture as a real
scaling problem. It does not establish that all of the integration delay is
serialization or that a particular cache design repairs it.

The locked Salsa `src/function/keep.rs` verifies recorded keys, captures
contributor graphs and contribution snapshots, and walks dependencies for
variant retention. It allocates a fresh scalar `pending`/`seen` walk for each
key. `AccumulatorGraph::capture_current` also creates a new graph for every
memo; `ContributionSnapshot::capture` starts from the current root and walks
descendant headers. A captured snapshot is attached to the pending variant,
not installed as reusable capture scratch on every visited child. A chain
therefore repeatedly exposes its prefixes to the retention walks.

There is also concrete serialization amplification. In
`src/function.rs::Ingredient::fingerprint`, a live persisted query value is
serialized again to compute its fingerprint; an encoded value uses its bytes.
In `src/input/input_field.rs`, fingerprinting a field delegates to the input's
`fingerprint_of`, which serializes the whole input. Distinct field edges can
therefore repeat serialization of the same input. This helps explain why a
large native graph can be more costly than its edge count alone suggests.

There is an integration trigger worth separating from the session-guard
checkpoint: `fdcfd81c` registered Cordial's native `CoverageGap` accumulator.
Salsa computes `has_accumulators` from registered ingredients, rather than
from whether a particular query actually emitted a diagnostic. When this is
true, `keep.rs` also considers native queries with cutoffs or tracked outputs.
The reduction likewise needs only a registered accumulator, without emitting
any values. This is a performance implication of enabling native accumulation,
not evidence that coverage values are semantically wrong.

No neighboring fork, dependency pin, or production source was changed for this
investigation. The full cfg integration scenario still fails its bounded runtime
check; the small reduction completes and exposes the work independently.

Possible remedies include sharing immutable descendant graphs between kept
roots, or reusing capture work within a protected retention pass. Bind any
reuse to the database, revision, and native output ownership: fingerprinting
can encounter lazily reconstructed producers, so a global raw-key cache is
not a safe repair. A compositional snapshot representation could avoid both
repeated walks and quadratic copies of overlapping descendant graphs.
Caching leaf fingerprints can reduce repeated serialization while leaving the
cost of flattening every root's transitive reads quadratic; those are separate
parts of a repair. In this reduction each input has two read fields, each field
fingerprint serializes the whole input, and both scalar capture and contribution
snapshot capture fingerprint the leaves. The observed four serializations per
reachable input/root pair agree with those two paths.

A useful repair should reduce chain serializer counts without making the star
case worse, then rerun the bounded cfg integration scenario. Use operation counts
for the small regression check rather than a fragile wall-clock threshold. Keep
Salsa's existing accumulator reuse coverage, especially
`native_output_variants_reuse_equal_fields_with_new_revision_stamps`,
`retained_descendant_diagnostics_do_not_require_live_fields`, and
`historical_diagnostics_survive_replaced_outputs_and_shared_descendants` in
`tests/salsa_accumulator_reuse.rs`: those cases constrain sharing by historical
execution and tracked-output ownership. An empty accumulator stream must also
invalidate appropriately if a later execution starts emitting diagnostics.

If eligibility is too broad, distinguish an execution with no contributions
from a native producer whose currently empty contribution stream must still
be tracked for later appearance or removal. Simply testing whether it emitted
a payload now is not sufficient. Do not disable accumulator retention or omit
completed contexts merely to make this test finish; those changes could lose
the evidence the new integration is meant to preserve.
