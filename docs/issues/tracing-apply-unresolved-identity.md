# Tracing apply treats unresolved macro identity as an absent instrument

Status: reproduced, corrected, and verified in Cordial.

## Reproduction

`tests/tracing_apply_unresolved.rs` supplies a real tracing dependency and asks
apply to instrument `guarded`:

```rust
use tracing::instrument as observe;
#[cfg(any())]
#[observe]
pub fn guarded() {}
```

Before the correction, the test failed in 11.50 s: apply reported one changed
function, one changed file, and zero unresolved gaps. It inserted an instrument
despite the existing alias. The inactive function is intentional: Cordial
collects syntax and recipes for these functions too, while no active native
scope can resolve the alias. Activating the function later would expose the
duplicate annotation.

## Diagnosis

The shared attribute collector already records `instrument_unresolved` when
native analysis lacks a scope. See `src/ir/source_attributes/native.rs` and
`src/ir/source_attributes.rs`. This is useful uncertainty from the engine.
Tracing apply filtered the attributes by `instrument == true`, discarding that
uncertainty and interpreting the empty result as permission to insert. The
syntax fallback recognizes conventional instrument spelling, so the alias
escaped that check. Strip and import decisions used the same lossy filter.

This is a Cordial consumer defect. Function-contract coverage and native
accumulator success do not establish attribute macro identity.

## Correction

Apply's insert, repair, and strip functions now require a `ResolvedRecipe`
borrowed from the selected snapshot-bound recipe. Its private constructor
requires known instrument identity for every attribute and at most one
instrument. Unknown or ambiguous identity on a selected recipe remains
unresolved and leaves source unchanged. Skip-policy functions intentionally
lacking a recipe remain policy skips with their checklist gaps open. Argument
support, edit locations, and transaction checks still have their own prerequisites.

Legacy serialized attributes without an `instrument_unresolved` field now
default to unknown. Deserialization cannot manufacture a resolution proof;
native reprojection can establish one. Explicitly recorded resolved attributes
retain their meaning.

Resolving additional cfg contexts may eventually provide the missing identity,
but apply must consume that shared evidence rather than guess from spelling or
perform its own source analysis.

## Verification

The three new tests pass in 22.73 s. Seven existing apply controls pass;
two unrelated newline controls fail as recorded in
[the normalized-source issue](apply-normalized-source-bytes.md).

- New regression covers insertion through an unresolved alias.
- Skip policy leaves the unresolved alias untouched and claims no applied gap.
- Legacy deserialization and round-trip keep identity unknown; explicit known
  noninstrument evidence remains known.
- Existing apply tests cover successful repair, matching recipes, preserved
  custom arguments, ambiguous annotations, and cfg alternatives.
