# Cordial capability APIs

Active follow-on plan, 2026-12-19. The completed engine adoption and its
validation history remain in [fork-engine-abstractions.md](fork-engine-abstractions.md).
This document tracks the next work without repeating those checkpoints.

## Contract

Establish evidence at the loader or native boundary, then require it in the
operations that depend on it. Keep portable identity, storage membership,
current presence, readable source, and semantic completeness distinct.
Private constructors protect evidence; consuming transitions protect ordering;
scoped borrows protect validity. Restore portable facts, then reestablish
capabilities for the current run. Never deserialize a proof of current validity.

The shared IR remains the consumer boundary. These changes must preserve native
cancellation, accumulator contributions, conservative analysis, and ordinary cfg
restoration. A phase proof does not imply transactional graph publication.

## Ordered work

### 1. Require retained contributions for publication — complete

- Return a consuming retained-result capability from `CompletedContext::retain`.
- Carry the context established by the active phase inside that capability.
- Derive harvesting and discovery contexts from the applied crate view.
- Expose harvest publication only on retained contributions; remove the caller's
  separate context argument. Keep raw publication private.
- Route leaf contributions through the same retained-result boundary.
- Preserve the native session boundary: only owned data crosses retention.

Acceptance: default all-target compilation, a minimal-feature library check,
the six flip-session cancellation regressions, and the successful gated-call
projection. Cancellation must still publish no failed contribution. Existing
context edges must retain their originating context.

This slice establishes phase ordering and carries the phase's context. It does
not yet brand graph nodes or prove the provenance of every field in a batch.

Validated: default all-target compilation, minimal-feature library compilation
(seven existing dead-code warnings), six cancellation regressions (208.84 s),
and the gated-call projection (239.42 s). The projection passed while logging
missing-source warnings for a prior temporary fixture; diagnosing those warnings
and the slow run remains separate from this ordering guarantee.

### 2. Establish source readiness before AST membership — ownership implemented; native guard pending

Start from [restored block source readiness](../issues/restored-block-source-readiness.md).
Capture the failing file's identity, owner, current membership, and contents
state. Distinguish inactive retained sources from active sources missing text.

Use non-parsing loader facts to classify ownership. Resolve active sources
through the shared loader's captured snapshot before constructing a readable
capability. Its access path must keep the matching bytes available throughout
the dependent operation; a residency boolean is insufficient. Represent an
inactive source separately from an active-source loading failure. Account for
generated sources and transitive retained dependencies.

Acceptance: a focused reproduction establishes the classification, and the
source-sensitive API requires the resulting evidence. If RA cannot preserve the
readability promise through its current API, document that precise prerequisite
instead of wrapping a check around a fallible or panicking access.

Diagnostic reproduction identified an inactive retained owner: its crate was
outside native `all_crates`, and its current source root had no path for the
file. The implementation now requires a private borrowed `CurrentModule` before
declaration-scope access, with a persisted per-crate membership cutoff and an
explicit inactive-crate absence. Five focused regressions pass (0.02 s),
including native save/restore, unchanged-revision matching adoption, readable
active cold text, source removal, and the incremental membership cutoff. The
original root-namespace workflow now passes unchanged (222.83 s), as does the
imports/attributes/macros/extern-alias workflow (317.95 s). Default all-target
and minimal-feature library compilation pass; the latter retains seven existing
dead-code warnings. Earlier fixtures still emit missing-path warnings.

Remaining prerequisite: RA's `FileContents` has no fallible, eviction-aware
readability guard. Documented the required native acquisition contract in the
issue; an outer source `Arc` or residency check cannot guarantee what a later
native parse reads. Do not claim active-source readiness from current ownership.

### 3. Separate persisted locators from current native handles — complete

Audit persisted scope-query keys against
[removed-module verification](../issues/removed-module-verification-panic.md).
Prefer structured, stable locators resolved against the current crate/block
maps. Include nested and body-local modules; preserve incremental bool cutoffs.
Audit transitive edges rather than filtering only the top-level root list.

Acceptance: removal becomes an explicit absent result before tracked-field
access where Cordial controls that boundary. Deleted-key handling inside Salsa
verification remains a separate native obligation. Do not claim the historical
failure fixed without its reproduction passing.

A Cargo-free native save/restore fixture reproduces the historical deleted-key
verification stack in 0.13 s. Audit confirms that Cordial's persisted module
scope query serves crate-level modules, including nested modules; body-local
modules use the separate block-membership path. Replace this query's tracked
key with an interned crate-and-name-path locator, and compare the resolved native
identity before accepting a retained handle.

Six focused regressions pass (0.07 s), including serial and parallel verification
with an explicitly deleted module after restore, cfg removal, nested owner
paths, unchanged function membership after a scope addition, and body-local
routing. The five retained-owner controls also pass. The historical saved-project
reproduction passes unchanged (558.68 s), including required project restoration
and comparison against independent current analysis. Default all-target and
minimal-feature library checks pass (seven existing minimal-feature warnings).
Generic native deleted/replaced-key handling remains outside this Cordial key
correction.

### 4. Bind projection identities and editable locations to their owner — complete

Choose the first concrete consumer that can mix graph nodes, source snapshots,
or cfg contexts. Introduce a projection scope or snapshot capability at that
boundary, then carry it through the relevant nodes and locations. Build on
`SemanticCallOrigin`; a written range alone does not prove current editability.
Reestablish evidence after IR restoration and before applying edits.

Acceptance: the chosen invalid combination is rejected by the API, with a
focused behavioral or compile-time regression. Preserve the shared loader/IR
path and avoid introducing a second source-analysis pipeline.

Tracing apply is the first consumer. Its private `ApplyInventory` is issued
only after the file's tracing and attribute inventories agree on their source
digest and the shared loader supplies matching text. All module projections of
the file must agree; recipe and attribute graph nodes must name that exact file.
`ApplyFile` owns that inventory and its working lines. Callers select a gap and
an edit policy; they cannot supply unrelated text, records, or attribute ranges
to its edit methods. Finishing consumes the file plan and validates the proposed
syntax. Existing disk-change and transaction checks remain in place.

Six Cargo-free snapshot regressions pass, including conflicting inventories,
missing attribute collection, distinct file owners, and restored IR. Existing
tracing snapshot controls pass (two tests, 24.70 s), as does rewriting an existing
instrument annotation (45.00 s). A tracing-only library check passes. This is a
concrete apply boundary, not a general brand for every graph node or cfg context.

### 5. Require coverage appropriate to an actual consumer — complete

Tracing apply now requires `ResolvedRecipe`, borrowed from the selected recipe
inside its snapshot-bound file. Its private constructor establishes the precise
domain: every attribute's instrument identity is known, with at most one
instrument. Insert, repair, and strip cannot accept an unchecked recipe. This
does not establish argument support or call-graph completeness. Successful
native coverage folds and function-contract gaps keep their existing meaning;
neither substitutes for attribute identity.

A real regression established the need: an inactive function's unresolved
instrument alias allowed a second annotation to be inserted (11.50 s before
the fix). The new regressions pass (three tests, 22.73 s), covering that alias,
legacy unknown identity through serialization, and a policy skip that leaves its
checklist gap open. Legacy projections missing identity evidence now remain
unknown until reprojection. Native accumulator error-chain preservation passes
separately. A default all-targets check passes.

Seven existing apply controls pass, including ambiguous annotations and
successful repair. Two CRLF controls fail at the normalized-text/raw-byte disk
boundary; their assertions remain intact. See
[the diagnosis and repair options](../issues/apply-normalized-source-bytes.md).
The alias defect is recorded in
[its resolved issue](../issues/tracing-apply-unresolved-identity.md).

The concrete consumer establishes the contract without a generic coverage
framework. End-of-plan `just check-features` verification passes all 92
configurations, with warnings and no feature-gate corrections required. The
manifest and lockfile were restored by the completed matrix run.

## Fork prerequisites and issue implications

| Issue | Preferred direction / boundary |
| --- | --- |
| [Source readiness](../issues/restored-block-source-readiness.md) | Loader-established readable capability, combined with correct inactive-source retirement or active-source rehydration. |
| [Removed module](../issues/removed-module-verification-panic.md) | Cordial stable locators plus native deleted/replaced-key handling before memo-table access. A session or revision token alone proves too little. |
| [Restored rename](../issues/restored-rename-loses-callee.md) | Keep the correctness assertion. Introduce body/source-map association proofs only if investigation establishes mismatched identities; typed unresolved output does not repair resolution. |
| [Detached-layer GC](../issues/detached-layer-gc-roots.md) | Native root registration or a collection capability accounting for every outstanding layer. Quiescence alone does not justify collection. |
| [Retention runtime](../issues/cfg-variant-retention-runtime.md) | Share dependency traversal with storage/execution-scoped ownership; fix repeated flattened work without dropping accumulator retention. |
| [Macro fingerprints](../issues/nested-macro-fingerprint-growth.md) | Share digest and volatility results within a valid native walk. Tokens bound reuse; the algorithm still needs repair. |
| [Session-query visibility](../issues/session-query-visibility.md) | Public concrete branded signatures with private implementation details; preserve native proofs through current forwarding functions. |
| [Cfg relowering](../issues/cfg-context-relowering.md) | Deferred native per-atom dependency interface; a Cordial context token cannot narrow whole-input dependencies. |
| [Cfg serialization](../issues/cfg-set-serialization-order.md) | Deferred canonical encoding at the actual native serialization boundary. |
| [Apply source bytes](../issues/apply-normalized-source-bytes.md) | Bind native normalized coordinates to exact original disk bytes; preserve both identities through edit finalization. |

## Verification and checkpoints

Use focused Cargo checks and tests after each scoped implementation. Keep the
existing test runner configuration. Commit validated checkpoints without
clearing the Cordial worklist, as requested for this session. Run the standard
feature matrix at the end of the addressable plan, rather than after every
slice. Record engine blockers separately; historical failures remain open until
their reproductions establish otherwise.

Update status and concise validation evidence here; keep detailed investigations
in their issue documents.
