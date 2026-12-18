# Tests against the Salsa and rust-analyzer forks

The December 2026 migration uses Salsa's `detached-handle` branch at
`757c9e037a9825c02917558486ffad9ef60cbdda` and rust-analyzer's `persistence`
branch at `36c3e15f09f406456c5a2eeb32004f8a24303407`. Cordial continues to
depend on the individual rust-analyzer crates for their internal APIs, all
from the fork's Git source. Cargo.lock records the revisions.

## Current contracts

The fork persists a whole definition map through `crate_local_def_map` and
`DefMapPair`. The former vendored per-module cells, module reuse reasons,
map seeding and captured flipped-map installation are absent. Tests should
read the current map and compare semantic answers with an independent
database after edits and cfg changes.

Solver types, generic arguments and parameter environments borrow the
database. Tests create them within a query phase, return owned observations,
and acquire an exclusive database borrow for collection. After collection or
restore they reconstruct the borrowed inputs. This replaces `StoredTy` and
the former `store`/`as_ref` conversions. HIR query phases attach the database
so that lazily decoded solver values have the required context.

Restored file inputs contain hashes and lengths. The test fixture resupplies
their matching text and checks that doing so starts no revision. Saved-session
tests start from the shared sysroot base, save their project state, then compare
the edited saved project with a separate project analysis using that base.

## Coverage changes

| Former coverage | Current coverage or disposition |
| --- | --- |
| Per-module fingerprints and reuse-reason traces | Whole-map stable fingerprints across repeated cfg changes and dependency changes; fresh-database comparisons include imports, globs, nested modules, macros and gated declarations. Reuse-reason counts belonged to the removed module-copy implementation. |
| Semantic effects of cfg and macro changes | Current declarations, gated impls, macro imports and exports, derive helpers, block maps, and file-to-module membership are checked through the current APIs. |
| Query introspection and run counters | Current query names, revision/write counters and segment reporting remain tested. |
| Id-map LRU behavior | Both capacity controls and forced memory pressure remain tested with more files than the id-map capacity. The tests explicitly set and restore process-wide policy. |
| File harvesting through manually installed flips | Current cfg setters and Cordial harvesting check function visibility, moved source ranges, undeclared files, and modules removed by changed macros. Context transitions and restored parity remain in `context_flips` and `flipped_maps_parity`. |
| Reading vanished IDs and catching a panic | Current declarations are traversed instead. An old interned identity is not evidence that a declaration remains present. |
| Per-module cells and decode counters | Map-creator memo residency, spill/reentry, unchanged identities and fingerprints, downstream cutoff reuse, and one-file item-tree invalidation remain checked. These counters measure function memos, **not tracked-field payload memory**; they do not prove the former per-module lazy-decoding or memory-release guarantee. |
| Enum, associated-item, macro and body-local owner selection | Edited and restored declaration snapshots are compared with a fresh database, including variants/fields, trait and impl methods, both macro forms, and nested body-local functions. RA's vendored `query_ownership` classifiers and private key exports are absent from the fork, so their owner-index, retirement-count and classifier-traffic contracts are retired rather than asserted through unrelated APIs. |
| Explicit native input release | A Cordial test query checks that releasing one input drops its payload, preserves another input's payload, and recreates an equivalent result, including after restore. This does not establish RA composite ownership classification. |
| Stored solver values and ownership classifiers | Borrowed-input tests preserve generic MIR, closure MIR, trait environments, const and anonymous-const evaluation, layout errors and early MIR errors across collection/restore. Associated-type shorthand and specialization retain semantic checks. |
| End-to-end restored module decoding | Saved-session tests compare semantic functions and calls after comments, renamed declarations and module removal; an unaffected module supplies a positive control. No per-module decoding claim is made. |

Fine-grained query-execution budgets tied to per-module projections and manual
flip layers are not restated as semantic assertions. Their removal changes the
performance coverage; a passing fresh-database comparison does not demonstrate
the old incremental-work budget. The remaining context lowering failure below
continues to expose one such loss.

## Failures left visible

The two issues deferred by the user remain unchanged:

1. `context_flips::a_context_that_keeps_the_atoms_of_the_one_before_does_not_lower_their_files_again`
   lowers two item trees where its expectation remains one. Lowering currently
   reads the whole cfg options input.
2. `saved_sets_order::equal_cfg_options_are_written_the_same` observes different
   serialized bytes for equal cfg sets built in different insertion orders.

The retained nested-macro fingerprint test exposes an additional regression:
`ra_def_map_storage::the_fingerprint_of_a_chain_of_nested_expansions_takes_the_time_of_the_chain_and_not_of_its_ways`.
Its original 400 ms limit remains. A local scaling probe measured approximately
5.9 ms at depth 9, 87 ms at depth 13 and 1.24 s at depth 17. The roughly
fifteenfold increase every four levels indicates repeated ancestry traversal,
not a constant timing adjustment. In the fork, `hir-expand/src/stable.rs`
recursively hashes macro-call locations and syntax-context outer expansions
without memoizing their shared ancestry. That is the apparent cause; the
fork has not been modified here. The temporary probe was removed and the
original regression assertion remains active.

Two added saved-session comparisons also fail and retain their assertions:

- `restored_module_data::a_declaration_edit_replaces_restored_module_facts`:
  renaming `inner::b` to `inner::replacement` and changing its caller produces
  the correct function list, but the restored caller has no resolved callee.
  The independent analysis resolves `replacement`.
- `restored_module_data::an_undeclared_module_contributes_no_saved_function_facts`:
  removing `mod inner` and its use from the caller panics in Salsa's
  `tracked_struct.rs` during parallel verification with "write lock taken;
  value leaked across threads or user functions not deterministic".
  An isolated backtrace reaches the memo table of `ModuleIdLt` while checking
  Cordial's persisted `module_declares` query. Its body-level existence check
  therefore does not protect this verification path.

These are correctness failures, not expectations adjusted for a removed
storage API. Their causes have not been established.

Focused passing runs exclude the first three failures using command-line
filters; the saved-session comparisons are run separately. None is marked
ignored or given a weaker expectation.

## Verification

- `cargo check --locked --all-targets` passes.
- `cfg_atoms`: 20 pass, including both LRU controls.
- `context_flips`: 19 pass with the deferred lowering-budget test filtered out.
- `flipped_maps_parity`: all 7 pass.
- `item_identity`: all 3 pass.
- `ra_def_map_storage`: 15 pass with the nested-macro test filtered out;
  that test separately fails at approximately 1.31 s with its 400 ms bound.
- `restored_module_data`: the comment-edit comparison passes; the other two
  comparisons fail both in the complete target and in isolated processes.
- Formatting and whitespace checks pass for the changed tests.

The combined focused run passes 64 tests, filtering out the two deferred
failures and the nested-macro performance failure. The three saved-session
comparisons above were checked separately.
