# Using the fork engines to strengthen Cordial's abstractions

The active follow-on worklist is [Cordial capability APIs](type-safety-capabilities.md).
This document preserves the engine adoption design and implementation history.

Architecture and adoption plan, 2026-12-18. The implementation checkpoints below
record native coverage, structured item identities, typed call provenance,
branded context reads, bounded type arguments, consuming context phases,
coverage-derived completeness, owned publication, and scoped native workers;
the numbered sections describe the broader adoption plan.
No performance improvement is claimed. The documented
[open fork issues](../issues/README.md) remain separate work.

The inspected revisions are Cordial `dd086683`, Salsa `detached-handle` at
`757c9e037a9825c02917558486ffad9ef60cbdda`, and rust-analyzer `persistence` at
`36c3e15f09f406456c5a2eeb32004f8a24303407`. Links to fork sources assume the
neighboring checkouts under `~/repos/`.

## Direction

The forks let Cordial carry evidence through its APIs: which database owns a
handle, whether a declaration exists in the current context, which query read
a value, and what keeps a borrowed solver value alive. Cordial should establish
those facts at a boundary and retain them in the types used inside that boundary.
That can replace repeated validation, ambiguous fallback states, and some
defensive panic handling with operations whose prerequisites are already met.

This also changes the shape of analysis. A query can return a small semantic
answer while contributing richer evidence about its coverage. Native accumulators
give that evidence its own incremental and persistence behavior. A better engine
therefore enables more precise abstractions, as well as potential reductions in
copying, repeated reads, and retained memory. Each performance claim still needs
measurement.

The existing shared IR remains the boundary for probes, assessors, reporters, and
apply. Native facts and evidence must reach it through the loader. Consumers
should not each open an RA session or reconstruct missing facts from source.

| Boundary | Current representation | Proposed direction |
| --- | --- | --- |
| Analysis coverage | Native contributions and tracked folds; the compatibility verdict derives from attached coverage | Domain-specific coverage decisions and provenance where consumers need them |
| Item identity and availability | Structured portable descriptors, branded keys, and presence checked within a context read | Preserve the separate portable, storage, and presence contracts |
| Query dependency reads | Branded context reads; ordinary references inside tracked queries | Query-read evidence where measured reuse across a hot loop warrants it |
| Solver values | Borrowed RA types, projected into owned semantic facts | Preserve native borrowing throughout reasoning; project once into the facts consumers need |
| Context transitions | A database-bound flip session; completed reads return owned publication batches; scoped native worker movements | Preserve the read, retention and publication order; resolve native GC roots before collection |
| Call provenance | Tagged source origins and bundled call resolution | Preserve location and resolution evidence through IR consumption |

## 1. Make analysis coverage a native query output

### What the fork provides

The [accumulator contract](../../../salsa/src/accumulator.rs) explicitly separates
contributions from a query's return value. Reexecution replaces contributions
even when the returned value compares equal. Retrieval follows the native
contributor graph, including cached descendants. Persisted contributions decode
lazily, and contribution headers can remain usable after return-value eviction.
Live retained variants preserve their own contributions; eligible persisted
variants can retain them across restart.

These properties matter directly to Cordial. A function can still have the same
return contract while the explanation of its incomplete analysis changes. A
scalar fingerprint cutoff must not hide that change. The fork maintains an
independent contributor lane for exactly this situation.

This is stronger than collecting messages in a process-global vector. It also
avoids putting every explanation in the main return value and making unrelated
consumers sensitive to changes in those explanations.

### Where Cordial can use it

At the initial inspection, [semantic queries](../../src/loader/database/queries.rs)
turned several distinct conditions into `incomplete = true`: unsupported types, missing
bodies, generated source, nested constructs, macro boundaries, and unresolved
calls. Some uncertainty is already represented more precisely by
[`ErrorFamilyGapReason`](../../src/ir/error_family.rs) and
[`SourceCallResolution`](../../src/ir/source_calls.rs). Those are useful models
to extend rather than replace with another parallel uncertainty vocabulary.

A first contribution type should describe a semantic coverage gap, with:

- A typed reason, preserving distinctions that affect a consumer's decision.
- Its analysis domain and owner, so a call-resolution gap does not automatically
  invalidate an unrelated signature fact.
- Source provenance, including expansion provenance when no written range exists.
- Portable identity sufficient to map the evidence into the current IR snapshot.

The contribution must own its data: Salsa accumulators require `'static` values.
Borrowed HIR types and database-lifetime handles cannot be retained in it. An
owned numeric ID alone is also insufficient for persistence unless its database
lineage and remapping are accounted for.

For a semantic root, retrieve native contributions and fold them into a narrow,
tracked coverage summary. When completeness controls a finding or an edit, that
summary must participate in the decision's dependencies. Moving `incomplete`
out of the return value without making its replacement dependency visible would
allow stale optimistic answers. The useful separation is between rich coverage
evidence and the small coverage decision a particular consumer needs.

The first implementation can keep the existing conservative boolean, populate
typed gaps alongside it, and check their relationship. Later, derive the
boolean or replace its uses with domain-specific coverage decisions once every
producer and consumer has an explicit contract.

### Important integration constraints

**Preserve the fused extraction and projection boundaries.**
[File extraction](../../src/loader/database/scan_queries.rs) parses once and
returns several collectors' facts; persisted projections retain independent
equality cutoffs. One accumulator emitted inside that shared extraction would
make all its contributions transitively reachable from every projection. Tag
and filter by domain, or introduce appropriately scoped producer wrappers.
Do not let a shared parse turn one collector's gap into every collector's gap.
Some collector failures currently become `None` before a fallback collection;
owned failure facts could preserve that distinction without reparsing. I/O,
cancellation, and storage failures still need an operational error path.

**Account for the separate result store.** `persisted_evidence` can return a
saved result through [the process result store](../../src/result_store.rs)
without calling the native producers. Adding an accumulator only inside
`direct_facts` would lose evidence on that path. A viable pilot stores a portable
bundle of semantic facts and coverage evidence, remaps both, and emits the saved
contributions while the tracked query is active. The native computation path
must emit the same logical evidence without duplicating it. Converging that
store with native Salsa persistence is a larger possible follow-up, not a
prerequisite disguised as a small accumulator change.

**Keep attribution explicit.** Native traversal visits a shared producer once;
it does not deduplicate equal payloads from different producers. Nor does it
automatically explain which call path made a shared gap relevant to a root.
Cordial's iterative reachability walk still owns recursive call-graph traversal,
root attribution, and semantic set formation. Accumulators do not replace that
algorithm or make Salsa fixpoint cycles accept contributions.

**Use fallible reads at the application boundary.** The fork exposes
`try_accumulated` with a typed
[`AccumulatorReadError`](../../../salsa/src/accumulator/error.rs).
Preserve its source chain. The infallible alternative can panic on decoding
failure, and accumulating outside an active tracked query also panics. The
fallible API addresses accumulator decoding, not every possible query failure.

**Measure the verification tradeoff.** The
[database verification contract](../../../salsa/src/database.rs) says registering
native accumulators makes closure verification use ordinary verification
without query execution instead of dependency flattening. This preserves
independent diagnostic changes. It also means adoption can affect saved-memo
verification beyond the pilot's payload size. Record restore time, verification
work, snapshot size, and the fork's `accumulator_payload_replays`,
`accumulator_graph_replays`, and `native_only_variants` counters. Explicitly own
the accumulator feature requirement in Cordial rather than relying on feature
unification through dependencies.

Execution counters and progress reporting should remain execution telemetry.
Accumulated evidence can be retrieved from a cache hit; it is not a record of
which work executed during this run.

## 2. Separate identity, database ownership, and current presence

The existing [`Present<'db>`](../../src/loader/database/queries.rs) is a useful
start: an interned identity does not itself prove that a function is declared
under the current cfg. Its constructors check declaration membership before
exposing evidence operations.

However, a lifetime shared by a handle and a database does not establish that
they belong to the same database. Nor does an identity that was present before
a context change establish presence afterward. These are different facts and
should have different representations:

1. **Portable item identity:** enough structured information to locate an item
   after restore, with an explicit unresolved outcome when it no longer exists.
2. **Database-bound key:** a live native identity belonging to one storage.
3. **Present item:** a database-bound key whose declaration has been checked in
   the current context read phase.

[`ItemKey`](../../src/loader/database/item_key.rs) currently interns a packed
descriptor string; parsing that string recovers file, crate, location, and macro
ancestry. Make those distinctions structured fields or an enum before interning,
and encode them canonically at the persistence boundary. Existing `Site` and
`Made` distinctions are a starting point. Generated and source-less items need
their own identity policies; a newtype does not make an unstable source location
stable across arbitrary edits.

Keep dense numeric IDs in the owned IR when useful, but bind their interpretation
to the snapshot and identity dictionary. The existing
[`SemanticSnapshot`](../../src/ir/semantic.rs) already distinguishes provenance
from permission to write; preserve that distinction.

Salsa's [`Session`, `Branded`, and `Detached`](../../../salsa/src/session.rs)
provide the native storage boundary. A fresh session brand prevents keys escaping
or crossing sessions. Adoption checks a raw key at entry; reads within the session
can then use that evidence. Start with Cordial-owned Salsa keys such as `FileKey`
and `ItemKey`, rather than assuming every HIR wrapper supports the same API.

`Detached` is useful for owned handles crossing host boundaries within a live
process. It includes a storage nonce; it is not a portable descriptor or a
cross-process identity format. Native adoption and attachment still contain
checks that can panic for invalid handles. A Cordial boundary must establish
their preconditions or expose an appropriate failure before invoking them.

A present-item capability should retain the actual session/context capability,
rather than accept an arbitrary database argument that happens to share its
lifetime. The context capability must also prevent mutation while it is live.
This can remove repeated membership validation inside that phase. It does not
repair the open removed-module verification failure: that path touches a native
key before Cordial's query body can perform its presence check.

## 3. Carry dependency evidence into repeated query reads

The fork's `with_query` and `Seared` API represent a further fact: a value has
already been read as a dependency of this tracked query. The
[session query tests](../../../salsa/tests/session_seared.rs) demonstrate
reusing that read through a loop without repeating the query lookup, while
retaining invalidation when the input changes.

This is worth evaluating in repeated module, declaration, and body analysis.
Read shared native facts once in the tracked query, retain the query-read proof,
and pass it through helper operations. Passing a value obtained outside the
query is not equivalent: it does not automatically register that dependency.

Use this where profiling identifies repeated reads. Cordial already hoists some
references, and those loops may have little to gain. The abstraction's value is
that it makes the dependency relationship explicit without requiring each helper
to reconstruct it; faster execution is a hypothesis to test.

For parallel harvesting, the fork's `with_movement` shares a brand across scoped
workers using cloned handles. Cancellation propagates to the outer operation.
Workers should return owned batches and merge them only after successful
completion: cancellation does not roll back mutations to a captured IR graph.
Salsa's attachment and RA's attachment for lazily decoded solver values are
separate requirements; a Cordial wrapper needs to satisfy both.

## 4. Reason with borrowed solver types, then project once

RA's current `Type<'db>`, `Callable<'db>`, solver types, regions, constants, and
argument slices encode how long their pooled storage remains readable. The
[`Uncollects` contract](../../../rust-analyzer/crates/hir-ty/src/next_solver/interner.rs)
provides evidence that collection cannot invalidate those borrows. This makes
plain borrowed reads possible in places formerly requiring ownership machinery.

Cordial should keep these native types through the reasoning phase, then produce
the smallest owned fact its IR consumers need. Avoid repeated conversion to
strings or prematurely reducing a type to `Unsupported`. For example, current
[type projection](../../src/loader/database/types.rs) deliberately rejects
generic ADTs. A consumer that needs nominal identity plus selected arguments
could receive a bounded structural representation of those facts, with an
explicit gap where normalization or resolution is unavailable. The lifetime
changes make richer analysis easier to hold safely; they do not establish the
semantic correctness of normalization or trait resolution by themselves.

Keep separate the contracts for cross-revision values, GC retention, and
immutability. The fork's structural `SalsaValue`, `Retained`, and `Immutable`
derives prove different things. Use the appropriate supported derive and native
handle tracing when extending query payloads. Making a wrapper `'static` through
lifetime erasure or adding an unchecked trait implementation would discard the
benefit of this engine upgrade. RA's interner also has thread affinity: construct
the interner within an attached worker rather than moving it between threads.

This phase structure creates an opportunity for real memory reclamation.
Cordial's [eviction code](../../src/loader/database/eviction.rs) drops memo
payloads, but that does not itself collect all solver pool entries. Production
code currently has no `collect_ty_garbage` call. At a quiescent boundary, after
borrowed outputs and worker clones have been released, evaluate RA's collection
through `Exclusive`.

Collection additionally needs the process-wide `Sole` proof. Other database
instances, including saved or scratch databases, can prevent it; the
[GC report](../../../rust-analyzer/crates/intern/src/gc.rs) records whether
collection actually happened. A failed attempt can still pay the tracing cost.
Measure live pool counts, peak memory, collection time, and subsequent query
work before choosing a policy. Do not insert collection after every file or
promise an RSS reduction merely because memo eviction ran.

## 5. Make a cfg read phase an explicit capability

The current [flip session](../../src/loader/database/contexts/flip.rs) owns cfg
changes, map rebuilding, query harvesting, variant retention, and restoration.
Its runtime state represents several stages of one protocol.

A callback or typestate interface can expose a context read phase that owns a
native session and brands its present items. That phase produces an owned batch.
Only after all borrowed facts have expired may Cordial capture variants, evict,
collect where possible, or write the next cfg state. Capture must retain the
current ordering: variants are kept after the final queries while that cfg is
still in force.

This makes it difficult to accidentally carry a context-specific presence proof
or borrowed solver value into the next context. It also offers a place to remove
state flags or `Option` checks when the public phase type already guarantees the
state. Identity can persist across contexts; membership must be re-established.

Use an explicit finishing path that handles cancellation and errors. Restoration
that can query, fail, or panic is not automatically made safe by hiding it in
`Drop`. The two deferred cfg issues still require their own engine fixes:
phase types do not improve per-atom dependency granularity or canonicalize set
serialization.

## 6. Replace ambiguous source and call states with valid alternatives

At the initial inspection, semantic body walking used `usize::MAX` as the range
for calls that exist only in an expansion, alongside expansion flags and written
ranges. A tagged origin can distinguish a written call, an expanded call
attributed to a written invocation, and an expansion-only call. Each case carries
the location information it actually has. Consumers can then request a written
range explicitly instead of interpreting a sentinel as a byte offset.

Similarly, `SemanticCall` keeps its target, output contract, and optional callee
as separate fields. A resolved-function variant could carry identity and callee
facts together; other callable and unresolved variants could carry their own
payloads and reasons. This rules out combinations that constructors currently
have to keep consistent. Preserve legitimate cases where a native target exists
but some callee facts remain unavailable; distinguish that state explicitly.

These changes fit the fork's approach even where no new fork API is required.
They should strengthen the existing digest and provenance checks before edits,
not turn generated or unresolved calls into apparently editable source.

## Adoption order and acceptance

### First slice: coverage evidence for semantic function analysis

Introduce one persisted, owned coverage contribution and a tracked coverage fold
alongside the existing semantic result. Connect it through native computation,
the external result-store handoff, and shared IR enrichment. Keep the current
conservative behavior while comparing the richer evidence. This exercises a
capability specifically designed into the fork without first redesigning every
identity or context API.

Acceptance should demonstrate:

- A changed gap with an equal semantic return value reaches the coverage consumer;
  an unaffected semantic projection remains reusable.
- Removing a gap removes its contribution, including after save/restore, cfg
  variant reuse, and return-value eviction.
- A shared producer is visited once through a diamond; equal payloads from
  distinct producers and root-specific attribution have defined behavior.
- Native restore and the external result-store path yield equivalent facts and
  coverage, including correctly remapped identities.
- A gap in one collector does not contaminate an unrelated projection.
- A decoding failure stays a typed operational error, and a failed/cancelled
  batch publishes no partial IR changes.
- Cold/warm analysis, restore/verification work, saved bytes, and retained memory
  are compared with the pre-accumulator baseline. Explain regressions rather
  than adjusting performance expectations to accommodate them.

The fork already has targeted evidence for backdating, ordering, persistence,
variant reuse, and eviction in
[its accumulator tests](../../../salsa/tests/salsa_accumulator_persistence.rs)
and [equal-return changes](../../../salsa/tests/accumulated_backdate.rs).
Those tests were read for this analysis; they were not rerun here. Cordial needs
integration tests at its own store, projection, context, and IR boundaries.

### Coverage pilot implementation checkpoint

The loader now emits a persisted native `CoverageGap` from semantic producers.
The owned IR exposes `SemanticCoverage`, with one `SemanticGap` per function and
reason. The scope is function contracts and the source-call inventory, including
reachable source functions; it does not establish coverage of unrelated analyses
or permission to apply an edit. Reasons distinguish unsupported outputs, missing
and generated bodies, nested functions, closures, macro boundaries, unresolved
calls, other callables, and unavailable reachable facts. Attribution identifies
the producer; an unavailable reachable function is attributed to its root.
Repeated equal reasons from one producer are normalized; different owners remain
distinct. Source ranges and full call-path explanations are follow-up work.

`SemanticFunction::incomplete` keeps its existing conservative behavior. Coverage
is optional so older serialized IR remains readable with unknown coverage. An
explicit empty inventory means complete only within this bounded domain. Scalar
semantic queries return their original facts without attached coverage; native
contributions have their own lane. Narrow tracked folds perform the fallible
accumulator reads and backdate unchanged inventories within a live database.
The folds are read at the owned projection boundary, outside persisted file
queries. The fork marks accumulator reads untracked; a nonpersisted fold under a
persisted file query also flattens that dependency when saved, making the restored
file query rerun. The existing per-file restore-reuse test caught that placement
error; keeping the scalar file memo independent avoids it.

The ordinary projection uses the shared persisted function inventory, and cfg
harvesting uses its current written functions, to attach folded coverage before
publishing semantic facts to the shared IR. Identity remapping includes gap owners. The
process result store keeps scalar facts, contributions, and the descriptions of
every identity in a versioned payload. Reading that payload remaps owners and
re-emits contributions inside the persisted query. Old scalar-only payloads and
payloads with incomplete identity dictionaries cause recomputation. Store writes
take place after the fold, outside the scalar query. Native saved databases are
already guarded by the executable fingerprint, so an older build's memos are
not treated as a complete contribution inventory by this build.

Accumulator read failures remain typed operational errors, with the native
`AccumulatorReadError`, its codec cause, and its original read location retained.
They do not become empty inventories or domain gaps. The reuse audit compares
coverage as well as scalar facts. Tracing inventories request only the scalar
facts they consume.

The removal regression also exposed a Cordial lifecycle distinction: an allocated
tracked block can outlive its declaration in the current source. The settle pass
now checks membership in the fork's current AST-ID map before asking for that
block's definition map. This preserves the full nested-function removal test
without catching a panic or weakening the expected result. It does not resolve
the separately recorded removed-module verification issue.

Integration verification is in `tests/semantic_coverage.rs`; the existing semantic
backend, macro, instrumented-call, and saved-state tests supply compatibility and
reuse checks. Runtime, retained-memory, eviction, and snapshot-size comparisons
against a build without the accumulator are still required before claiming a
performance gain. Broader coverage domains and replacing boolean-based consumer
decisions remain later adoption work.

Validation on 2026-12-18:

- `cargo check --locked --all-targets` passed.
- `semantic_coverage` passed all five tests, covering equal-scalar edits,
  diamonds/cycles, removal, native restore, cfg owner remapping, fresh-process
  contribution replay, old store payload recomputation, and native error chains.
- `semantic_backend` (one), `macro_calls` (four), and `instrumented_calls` (three)
  passed against the final projection boundary.
- The three `saved_state` tests matching `a_restored_run` passed unchanged:
  per-file collectors and semantic evidence stay reused, unchanged restores do
  not rewrite snapshots, and edited runs remain correct and save new state.
- New files passed targeted `rustfmt --check`; `git diff --check` passed.
  Whole-repository formatting still reports existing drift and was not rewritten.

Test binaries ran serially through the local Cargo runner configuration at
`target/test-memory-limit.toml`, with `MemoryMax=16G`, `MemorySwapMax=0`, and
`TMPDIR` forced to the disk-backed `target/test-tmp` directory. The restore-reuse
run stayed below the cap with no limit or OOM events. The existing engine issue
assertions remain enabled; this checkpoint does not claim the full suite is
green or resolve the issues recorded under `docs/issues/`.

## Implementation checkpoint: structured item identities

`ItemKey` now interns a structured descriptor instead of an encoded string.
Declaration lookup and the generated-definition indexes consume that descriptor
directly. The representation retains distinctions that used to be recovered by
parsing text on each read:

- Item kinds are exhaustive, so source lookup cannot receive an arbitrary numeric
  kind and silently fall through.
- Written, expanded, and derived definitions have distinct origin payloads. An
  expansion carries its first offset separately, excluding an empty expansion
  chain. Derivation retains the ancestry of the type it was synthesized for.
- Ordinary real and virtual sites differ from cfg-only sites. File and crate
  scopes also have their own descriptor variants.

These descriptors remain portable provenance, rather than proofs that a native
definition exists now or that source may be edited. `Present` and the native
availability checks still establish current presence. In particular, RA's
`original_range` can fall back to a macro invocation range when precise mapping
fails; an expansion's identity must not turn that display range into permission
to edit. Call-site range provenance remains a separate following slice.

The persisted field and generated-index keys keep their previous string encoding
through the descriptor's Serde boundary. External identity dictionaries decode
once when entering the interner. Unknown, malformed, or noncanonical strings
remain unresolved and retain their exact bytes instead of aliasing a canonical
key. Semantic fingerprints continue hashing the sorted encoded strings, so the
internal enum's different `Hash` implementation does not change that contract.
Salsa restores interned fields by hashing their decoded values, preserving the
mapping between a restored ID and its structured descriptor.

Validation for this checkpoint:

- `item_descriptor`: 3 passed, including byte-for-byte compatibility with the old
  string codec, unresolved-key preservation, and distinct origin payloads.
- `item_identity`: 3 passed, covering written and generated lookup, duplicate
  names, and stable descriptions in separate databases.
- `context_item_identity`: 4 passed, covering cfg-only definitions and identity
  stability across context numbering.
- `saved_state`: the identity-preserving restore and zero per-file-collector
  reexecution tests both passed.
- `semantic_coverage`: fresh-process result-store replay passed, including
  remapped owner identities and replacement of legacy evidence payloads.
- `cargo check --locked --all-targets`, targeted formatting of the new files,
  and `git diff --check` passed.

The 13 selected tests ran serially under the same 16 GiB scope limit and
disk-backed temporary directory described above. No existing issue assertions
were disabled or changed.

## Implementation checkpoint: typed call provenance

Semantic calls now retain a `SemanticCallOrigin`: a written expression, an
expanded call attributed to its outermost written invocation, or a call in a
generated body with no established source location. The body walker also carries
a tagged coordinate space, so nested expansions retain their written invocation
without interpreting expansion offsets as source coordinates. The generated-body
sentinel and its special-case range translation are gone.

`written_range()` establishes that a location belongs to a written expression;
`display_range()` can also locate a macro invocation. The shared source-call
resolver explicitly requests the former before joining semantic calls to syntax.
Snapshot freshness, namespace, and transformation contracts remain separate
requirements for editing. All call origins still contribute semantic targets and
reachability edges, including generated calls with no source location.

This follows the distinction in the fork's `Semantics::original_range`: upmapping
can fall back to a macro invocation when a precise mapping is unavailable. That
fallback is useful for display, but cannot establish a written call expression.
Call provenance is collected once by the shared loader and retained in the IR;
consumers do not rescan source to recover it.

Evidence payloads now use version 2. Earlier payloads are recomputed because an
untagged range cannot establish whether it describes a written call or a macro
invocation. Typed IR decoding also rejects calls missing origin evidence rather
than defaulting them to written calls. Reuse comparisons include origin changes,
even when the displayed location stays the same.

Validation:

- `instrumented_calls`: 3 passed, including generated-body origins and retained
  reachability edges.
- `macro_calls`: 6 passed, including nested invocation provenance and anchor
  changes after source edits.
- `ir_evidence_reads`: 7 passed, including rejection of untagged call evidence.
- `semantic_backend`: 1 passed.
- `semantic_coverage`: fresh-process result-store replay passed, including
  portable owner remapping and recomputation of scalar-only and untagged-call
  payloads. The subsequent reader reused the replacement evidence.
- `strategy_call_resolution`: 3 passed and 2 failed. Both failures also reproduce
  from an archive of the unchanged `b494dfe8` checkpoint: the imports/attributes
  test and root-namespace ambiguity test panic while priming retained block
  declarations. `block_exists` requests an AST map for restored file text that
  has neither resident bytes nor a reload source. This is a source-readiness
  prerequisite of the earlier block-membership guard, separate from call
  provenance; the failures and their assertions remain intact.
- `cargo check --locked --all-targets`, targeted formatting of the new files and
  macro/instrumented-call tests, and `git diff --check` passed.

### Bundled call resolution checkpoint

`SemanticCall` now stores its origin and a tagged `SemanticCallResolution`.
Resolved functions carry identity, callee facts, and instantiated output together.
`FunctionWithoutCallee` retains identity and output when descriptive facts are
unavailable; other callables carry their output, and unresolved calls have no
callee or output payload. Target, output, and callee reads derive from this one
representation. There is no independent callee setter.

This follows the native `Callable` distinction in RA: `as_function()` identifies
functions (including built-in derive methods), while closures, constructors, and
function pointers still have instantiated return types. Collector coverage keeps
the existing unresolved-call, other-callable, and unsupported-output distinctions.
Identity remapping visits targets and outputs in each applicable variant.

Portable evidence is version 3. Old split target/output/callee payloads are
recomputed; decoding does not invent a resolution from them. Native saved project
states and projection stores are already scoped to the executable fingerprint.
The public `target()` convenience read now returns a copied `SemanticCallTarget`,
and `callee()` returns `Option<&SemanticCallee>`.

Validation:

- All 24 tests in `semantic_call_resolution`, `ir_evidence_reads`,
  `semantic_callees`, `semantic_backend`, `macro_calls`, and `instrumented_calls`
  passed. These cover contradictory payload rejection, unavailable callee facts,
  native callable outputs, generated-call reachability, and edit invalidation.
- Fresh-process result-store replay passed eight phases. Remapped target and gap
  identities survived without callee descriptions, call edges remained intact,
  and scalar-only, untagged-origin, and split-resolution formats recomputed and
  then replayed without collector executions.
- The focused direct-source-call test passed, retaining source resolution and
  incoming call edges.
- The focused cfg comparison test passed: a context-selected target change
  reports only `CallsTarget`, preserving the existing difference categories.
- `cargo check --locked --all-targets`, formatting checks on the new module and
  resolution/callee tests, and `git diff --check` passed.

## Implementation checkpoint: branded context reads

`SourceDatabase::read_context` now lends a `ContextRead` for the immutable
database state currently in force. It establishes both RA's thread attachment
and Salsa's native session. `ContextFunction` retains that session and exposes
source locations, projection identities, and owned semantic evidence, without
exposing the native HIR handle. The higher-ranked callback keeps the session's
brand out of its result, and the database borrow prevents edits or cfg flips
until the read ends.

File keys are constructed through the native session. A present-item capability
retains its checked declaration and branded item key, and reads evidence through
the retained session rather than accepting a separate database argument.
Descriptor resolution and declaration membership remain entry checks: neither
an allocated native slot nor a function written behind a disabled cfg proves
current membership. These checks still protect restored and context-specific
identities.

Context harvesting and the differential reuse audit use this API. Leaf
harvesting keeps its discovered functions inside the read, finishes priming
workers there, and returns an owned `Vec<LeafFunction>`. The caller merges it
only after success. The old copied-file lookup and its redundant optional branch
are removed; cfg contexts read the original files in place. Function evidence
is translated to source coordinates at the capability boundary, preserving the
special handling of attribute-generated bodies.

Native cancellation becomes a `CordialError` whose source remains the original
`salsa::Cancelled`. Other panics propagate. Cancellation does not roll back
captured mutations, so the callback documents that limitation; main IR harvesting
still follows the existing error/restore path rather than claiming transactional
publication. Query bodies and priming workers retain their native cancellation
unwind behavior. Coverage folding and portable result storage keep their existing
boundary, independent of scalar persisted queries.

This checkpoint did not replace the flip session with full typestate or move
restoration into `Drop`. Planning, variant capture, eviction, and restoration
retain their explicit order after reads finish. Broader phase types and scoped
native worker movements remain possible follow-ups. No performance gain is claimed.

Validation:

- The context-read integration tests passed: owned evidence survives an edit,
  the next read uses current facts and coverage, cancellation retains its source,
  and ordinary panics propagate. Three rustdoc examples passed, including
  compile failures for an escaping function and an edit during a read.
- Focused cfg-flip and saved-state restoration tests passed. The leaf,
  instrumented-call, and macro-call suites passed (10 tests).
- All five semantic-coverage tests passed together on repeat. The saved cfg
  coverage test initially failed without a diagnostic in a grouped run, then
  passed alone and in the repeated suite; the intermittent failure is unresolved.
- `cargo check --locked --all-targets` and the minimal library configuration
  passed. The latter exposed existing gated import and observability errors,
  reproduced at the previous commit and corrected here. Cargo hack remains for
  the end of the plan.
- Formatting checks on the new module and integration test, plus
  `git diff --check`, passed.

## Implementation checkpoint: bounded generic type evidence

`SemanticType::Adt` now retains its instantiated type arguments. The loader
reasons over RA's borrowed `Type` values throughout classification, then projects
once into owned IR facts. This distinguishes, for example, `Failure<u32>` from
`Failure<u64>` in return contracts, resolved call outputs, and the reachable
error summary; the latter previously collapsed both to `Unsupported`.

The projection permits eight levels and 64 nodes per success, error, or ordinary
return type. Exceeding either bound yields `Unsupported`. Native argument holes
for lifetimes or const parameters also remain unsupported rather than being
silently discarded. An ADT can retain an unsupported child, such as a reference,
and completeness checks recursively find it. Core `Result` classification still
requires its actual definition and does not strip references or compare names.

Every nested definition participates in portable identity collection and
remapping. Portable evidence now uses version 4, invalidating older summaries
that did not retain arguments. Native saved state already uses an executable
fingerprint, so it does not restore native values across this build change.

Validation:

- Two new integration tests passed, covering distinct generic errors,
  call outputs, an alias with nested arguments, source edits, nested unsupported
  arguments, reference/const/lifetime boundaries, and both projection limits.
- The existing semantic backend integration test passed, retaining its
  identity, invalidation, alias, and unsupported-type checks.
- The cross-process evidence test passed through ten phases. It forces nested
  ADT IDs through the portable dictionary, checks them against a current type,
  and verifies replay without direct/reachable query executions. Old scalar,
  untagged-origin, split-resolution, and argument-free evidence recompute and
  then replay.
- Default all-targets and minimal library Cargo checks passed. Formatting checks
  on the projection and new integration test, plus `git diff --check`, passed.

## Implementation checkpoint: database-bound flip sessions

`FlipSession` now exclusively borrows its `SourceDatabase` and retains a required
`FlipRun` alongside the ordinary cfgs. The detached session and its always-present
`Option<FlipRun>` are gone. Context and leaf passes execute through the bound
session, so callers cannot pair the session with another database or forget its
ordinary-state metadata.

`SourceDatabase::with_flips` owns the completion path. It restores the ordinary
cfg, swaps back the memo layer, and settles maps after success, returned errors,
or native Salsa cancellation from its callback. Previously a failed shared leaf
pass could return before the caller reached `finish_session`, leaving the
database under a flipped cfg. Separate context and leaf sessions use the same
completion path; resumable runs retain their existing stage boundaries.

Failed reads also bypass per-context variant capture. Retaining a variant after
a cancelled leaf query reproduced an RA module-map panic on a subsequent
projection, even though ordinary facts were restored correctly. Returning the
error directly to the scope, before variant capture, fixes that reproducer.
The context pass likewise retains only completed contexts; an optional-context
failure still publishes an incomplete plan under the existing error policy.

Restoration remains explicit and can itself unwind. Other panics propagate
without attempting restoration, and graph mutations captured by the callback
are not rolled back. This is a database-bound session rather than full context
typestate: per-context planning, variant capture, and eviction still follow their
explicit order while that context's cfg is active. No performance gain is claimed.

Validation:

- Three new regression tests passed: cancellation returned from a native read,
  cancellation after that read, and incomplete optional-context evidence. Each
  checks ordinary cfg restoration and a successful subsequent projection using
  the same database.
- The existing leaf-function suite and focused gated-call and shared-session
  tests passed. The shared-session test still observes one restoration across
  context and leaf collection.
- The saved-state test passed: restoring an unchanged workspace reruns none of
  the per-file collectors.
- The additional `cfg_contexts` check
  `compatible_requests_share_contexts_and_exclusive_ones_never_do` had not
  completed at this checkpoint; no pass or failure is claimed for it.
- Default all-targets and minimal library Cargo checks passed. The minimal
  build retains seven existing dead-code warnings. Formatting of the new test
  and `git diff --check` passed.

## Implementation checkpoint: consuming context phases

Each context now enters through an `ActiveContext` that exclusively borrows the
bound flip session's database. Its callback lends only the immutable database
and that context's crate view. Successful reads and follow-up planning produce a
`CompletedContext` holding an owned result; consuming it retires values and
captures variants exactly once. A failed read produces no completion capability.
Conflicting merged requests use a separate discard path. The detached mutable
database/cfg/run tuple is gone from both context and leaf passes.

The callback runs within native `with_session`, covering gate discovery as well
as nested branded semantic reads. Native cancellation cannot certify completion,
including a cancellation caught inside the callback. The enclosing flip session
still restores ordinary state. The leaf pass merges its owned evidence only
after completion is retained; source borrows cannot cross that transition.

This establishes the read-to-retirement boundary, rather than a transaction over
the entire graph. Context harvesting still mutates captured graph and planning
state; errors can leave those captures partially updated under the existing
incomplete-plan policy. Other panics and restoration failures retain their
previous behavior. Collection remains deferred for the root-coverage issue below.

Validation:

- All four cancellation/restoration tests passed, including cancellation during
  leaf gate discovery, after its evidence read. Each reuses the restored database
  for a successful projection. The suite took 259 seconds excluding compilation.
- The gated-call test passed in 122 seconds; the shared-session test passed in
  81 seconds and still observes one restoration across context and leaf passes.
- Default all-targets and minimal library checks passed. The minimal build keeps
  its seven existing dead-code warnings. Focused formatting and diff checks passed.

## Implementation checkpoint: coverage-derived completeness

Native coverage is now the single producer of the completeness verdict. Body
walking emits typed gaps without maintaining a second mutable boolean, and the
reachability walk no longer propagates that boolean across callees. Attaching
`SemanticCoverage` derives `SemanticFunction::incomplete`; its independent setter
is removed. New scalar-only facts conservatively report incomplete because they
carry no coverage proof. Removing attached coverage restores that verdict.

This strengthens the separation between semantic values and their coverage.
Clearing a gap can now leave scalar direct/reachable answers equal while the
native contribution lane updates the coverage fold. Public materialization still
attaches the current fold outside persisted file queries. Consumers receive the
same complete/incomplete result without dual writes in every producer.

The version 4 portable store schema is unchanged. Import normalizes its scalar
facts before replaying contributions, so an older parallel flag cannot influence
the projected verdict. Native saved state remains executable-fingerprint scoped.
Legacy serialized IR without native coverage keeps its historical boolean when
decoded; this checkpoint does not claim that arbitrary legacy JSON establishes
the new producer invariant.

Validation:

- The diamond/cycle integration test checks scalar reuse when gaps are added
  and when they are cleared, while all affected roots receive current coverage.
- Fresh-process replay deliberately reverses stored scalar flags for complete
  and incomplete functions. Native contributions restore both verdicts without
  executing direct or reachable semantic queries.
- All five coverage tests passed, including native save/restore and cfg-owner
  remapping. The integration suite took 429 seconds excluding compilation.
- The seven typed IR-read tests passed, preserving legacy serialized evidence
  and validation behavior.
- All six macro-call tests, the semantic backend test, and both bounded generic
  type tests passed. Default all-targets and minimal library checks passed; the
  minimal build retains its seven existing dead-code warnings. `git diff --check`
  passed. No existing issue assertions were disabled or changed.

### Quiescent collection investigation: detached layer roots

The first collection prerequisite exposed a native root-coverage issue.
`SourceDatabase::flip_layer` owns detached memo allocations between phases.
A Salsa-only reproduction confirms that an output with symbolic handle `200`
is absent from `Exclusive::trace_handles` while the detached layer owns it,
then present after restoring that layer. `Exclusive::sole` succeeds while the
layer is detached. The resident-output control passes; the ignored diagnostic's
desired root-coverage assertion fails in 0.03 seconds, excluding compilation.
No actual pooled allocation is freed or dereferenced by this test.

The [issue diagnosis](../issues/detached-layer-gc-roots.md) records the native
ownership paths and options for storage-owned roots or a stronger collection
capability. Cordial currently does not invoke the collector. Keep production
collection deferred until all retained allocations can be rooted or their
existence prevents obtaining that capability; `&mut SourceDatabase` and `Sole`
alone do not establish that requirement. Measure collection policy only after
this prerequisite is resolved.

## Implementation checkpoint: owned context publication

The consuming read phase now returns owned contributions for context graph
attributes, trait implementations, internal and external call edges, activity,
observability, and follow-up planning. The harvest borrows the graph and earlier
activity immutably. `Discovery` reads prior coverage without mutating it and
returns only new requests and coverage; both the context and leaf passes publish
that contribution after their completed read is retained. The native session's
cancellation check therefore covers harvesting and follow-up discovery before
any of those contributions reach shared pass state.

Ordinary-file definitions remain cached across successful contexts. A new
activity contribution borrows those cached definitions and appends only its own
context entries; it does not clone the graph, the accumulated activity, or the
observability inventory. File-reading and observability reuse caches are local
to the pass and are discarded when a failed context ends it. The plan continues
to record a context when attempted, including an attempt that fails.

This establishes publication after successful native reads, rather than general
rollback. Graph publication still calls fallible mutation APIs, activity flushes
remain fallible, and native retirement, variant retention and ordinary-state
restoration can still fail or panic. Attribute decoding and serialization for
the harvested graph batch finish before that batch starts writing.

Validation:

- All six flip-session cancellation tests passed in 138 seconds, excluding
  compilation. The early evidence failure and new failures after call resolution
  and during follow-up context planning publish no activity, function facts or
  context call edges. Every case restores the ordinary cfg and permits a fresh
  projection. The existing leaf cancellation checks still pass.
- The successful gated-call regression passed in 31 seconds, retaining its
  activity, facts, context edges and ordinary-build expectations.
- The minimal library build passed with its seven existing dead-code warnings.
- The default `cargo check --all-targets` passed.

## Implementation checkpoint: scoped worker ownership

Query rounds now use a reusable Rayon pool whose scope joins all workers before
returning. Items, callbacks and resources may borrow the caller; each worker
owns its resource until it exits. The asynchronous child-job driver retains its
Tokio runtime. Query rounds create neither per-round threads nor per-item tasks.

Admission is an owned permit, separate from resource ownership. Its destructor
releases admission even when the work or stop callback unwinds, and the round
resumes the first panic only after its workers have joined. A condition variable
applies pressure-limit changes to subsequent admission without semaphore debt.

All eight worker-pool tests pass in two seconds, including borrowed non-Clone
items and resources, stop-callback unwinding, pressure changes during a round,
exclusive resource use, early stopping and thread reuse. The default all-target
check passes. Native movement integration is the next consumer of this boundary.

## Implementation checkpoint: native worker movements

Each priming round now borrows one native Salsa movement. Workers enter it with
their own cloned storage handles and receive a session with the movement's brand.
RA is attached while each item runs. Every player and worker finishes before the
round returns, releasing the handles before between-chunk eviction or the next
cfg transition. Native cancellation stops further claims and propagates after
all workers join; ordinary panics retain the same propagation behavior.

Priming callbacks now require a native session. Function evidence retains its
presence check and branded key through `Present`, and tracing inventories use
their session-bound query entry point. File-scan collectors still call their
existing query APIs from inside the attached player. Operational evidence errors
remain the subsequent projection's responsibility, as before.

The scoped boundary removes `Clone`, `Send` and `'static` requirements from
priming items: shared access requires only `Sync`. It also removes the extra
input-vector copies and `Arc`-owned callbacks and statistics. This is a structural
reduction in ownership machinery; runtime and memory improvements are unmeasured.

Validation:

- All ten worker tests pass, including movement-branded keys shared across
  workers, exclusive mutation after joining, and an ignored player cancellation
  that still cancels the enclosing movement. The borrowed-resource fixture also
  uses worker-local `Cell` state, protecting the absence of a `Sync` requirement
  on owned resources.
- All six cfg cancellation tests pass in 214 seconds, including the assertion
  that leaf priming raises its cancellation on a query worker.
- The successful gated-call projection passes. Default all-target and minimal
  library checks pass; the latter has its seven existing dead-code warnings.
- All three focused saved-state tests pass in 524 seconds. Restored runs execute
  neither the per-file collectors nor saved semantic evidence; an unchanged run
  saves nothing, while an edited run saves its new state.
- Formatting checks on the context-read module and worker/cancellation tests,
  and `git diff --check`, pass.
- The standard 92-configuration feature sweep completed. Three configurations
  initially failed in the panic-recovery fallback without `verus_ir`: the native
  source input now owns an `Arc<str>`, while this branch still passed `&String`.
  The fallback now supplies the owned source. All three failed configurations
  (`panics`, `antipatterns,panics`, and `cfg_hygiene,panics`) passed focused
  rechecks; the other 89 configurations passed during the sweep. No test
  expectations were changed for this repair. The sweep retains a nonzero exit
  status for its three earlier failures.
- `panics_verus` with only the `panics` feature passed its fallback recovery test
  in 63 seconds, excluding compilation, exercising the repaired owned source
  input without `verus_ir`.

The generated single-key query API currently exposes a private configuration
projection across module boundaries. A producer-local forwarding function
preserves the native proof; this integration uses that established pattern for
tracing inventories. The [diagnosis and reduced reproduction](../issues/session-query-visibility.md)
record the native API limitation separately.

### Following slices

The concrete integration slices above are implemented. The remaining work has
an adoption prerequisite: a consumer contract for broader coverage, measurements
showing repeated query reads, or a native root contract that covers detached
layers. These are not blockers to building and running Cordial. The recorded
engine regressions remain open, with their assertions intact.

1. Add domain-specific coverage decisions and source provenance when an IR
   consumer has a concrete contract requiring them. The current fold covers
   function contracts and the reachable source-call inventory, not all analyses.
2. Pilot query-read evidence in a measured hot loop.
3. Resolve the native retained-layer root contract, then measure a quiescent
   collection policy with database residency and `Sole` availability understood.

The inspected item projection already hoists file facts before its item loop.
Reachability reads each visited function once, apart from its root's initial
read, and declaration checks occur in distinct tracked queries. Those sites do
not establish a useful repeated-read pilot: a `Seared` value belongs to the query
that read it and cannot be shared as proof for unrelated queries. Keep profiling
as the entry condition instead of adding wrappers without demonstrated reuse.

Stable fingerprinting and cutoff registration also deserve typed boundaries.
The current [registration layer](../../src/loader/database/def_map_cutoff.rs)
associates query names through strings. A Cordial wrapper can centralize those
associations; making their relationship compiler-checked would require a
corresponding typed fork API. A typed hash still needs an exhaustive, stable
semantic fingerprint. Neither naming improvements nor accumulator adoption
substitute for fixing the open fingerprint and restore regressions.

The intended outcome is a loader that holds native proofs while doing semantic
work and emits portable facts with explicit coverage into the IR. That offers
more precise decisions with fewer reconstructed prerequisites, while preserving
Cordial's single collection path and conservative editing guarantees.
