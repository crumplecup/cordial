# Flip-made structs keep their ids

**Status:** in progress (2026-12-03). The working tree is red; nothing described under "Uncommitted" may be committed until its tests pass.

Open list for the whole area: [flip-reuse-open-items.md](flip-reuse-open-items.md).

## Goal

After a small edit, work follows the change and not the workspace. The flips of a context must not redo the crates the edit did not touch.

## Reproduction

- `tests/untouched_crate_after_an_edit.rs` (slow; behind `not(feature = "quick")`): a two-crate workspace (`base`, `app`), `base` with
  macro-made impls inside `const _` blocks, `cfg_attr(not(kani))` functions, a `kani`-only module and integration tests. An edit to `app`
  runs 185 queries in the flips with 3 modules in `base` and 267 with 9. A run with nothing changed does as much.
- `tests/salsa_variants.rs`, `what_read_a_struct_only_a_flip_makes_is_given_back_to_a_later_process` (under 0.1 s): cause 2 alone.

Run the slow one with `cargo nextest run --profile slow --no-default-features --features full --test untouched_crate_after_an_edit`.

## Causes found

1. **Trait impl keys have no describer** (open item 8). `direct_facts` reads them with plain `salsa::keyed::read`, so capture refuses the
   result (`salsa::variants`: "a result is not kept ... read=\"keyed\""), and `persisted_evidence`, which reads it, is refused too. Not
   started. The fix is describers for impl keys in `vendor/ra_ap_hir_ty/src/method_resolution.rs`, as the definition map's keys have in
   `vendor/ra_ap_hir_def/src/nameres.rs` (`key_kinds`).
2. **A struct only a flip makes is another struct each run.** Confirmed from `cordial::scope` debug events ("the cells of a crate's modules,
   by module"): the `kani`-only module's cell is `0x2038f`, `0x24481`, `0x200024481` over three runs while the others keep theirs. So
   `crate_module_cells` differs every run, and `trait_impls_for_crate` and `inherent_impls_for_crate` are refused. Mechanism: when a flip's
   run of a maker made other structs than the ordinary run, salsa leaves the flip's memo in the slot out of date; the rebuild after the
   flips is seeded from it, does not make the flip-only structs, and deletes them as stale.

## Decision (Erik, 2026-12-03)

Keep flip-made structs allocated and give a later flip the same ids. Under RAM pressure, write to disk rather than evict ("cache instead of
crash"): cordial has over 80 feature flags, so state spaces multiply. Do not rush to evict, which risks recalculation cycles. Restore ids
and reuse state.

Order of work:

1. Keep the structs and their ids (in progress).
2. Make kept results spill under memory pressure, as memo values do. Today `spill_persisted` walks memo slots only, so kept results stay in
   RAM. RAM held by this state has not been measured.
3. Spill the data of the structs themselves.

## Uncommitted (step 1)

In `vendor/salsa/src/function.rs` and `function/execute.rs`:

- `held`: per maker key, the `(Identity, Id)` of structs a flip is why it stopped or started making. Saved as `held:{key}` map entries.
- `delete_of_stale`: while a layer is recorded, stale structs are held and not deleted; after, held ones are not deleted.
- `take_replaced_struct_makers`: structs in the flip's memo and not in the ordinary one are held.
- `held_of`: a run is seeded with the held ids that are still there.

The salsa repro for cause 2 and 51 of 52 salsa tests pass with it.

**The failing test is a real wrong answer:** `a_kept_result_that_is_a_handle_to_a_struct_since_replaced_is_not_given_back`. A kept result
holding a struct handle was guarded by "the struct is still allocated". A held struct is allocated though its maker no longer makes it, so
the stale handle is given back.

**Next:** mark a held struct that the current run of its maker did not make as dormant (a flag on the tracked struct's slot, set where
`delete_of_stale` holds it, cleared where it is made again, and saved). A dormant struct must answer as a deleted one does to everything
that checks: `fingerprint` (kept results), and field `maybe_changed_after` (memo verification). It differs only in that its slot and id are
not given to anything else.

Also to check before committing (the main risk of keeping structs): cordial deletes flip-only cells on purpose today, so that vanished block
modules can be told (`settle_flipped_crates`, `settle_ordinary` in `src/loader/database/contexts/flip.rs`). Run `context_flips`,
`flipped_maps_parity`, `flipped_impls_after_flips` and `cfg_atoms`, watch for `salsa::dead_read`, and add a test where a module disappears
from a context.

## Working rules that matter here

- Reproduce in the smallest test first (salsa or definition map, under a second) and see it fail before fixing.
- Never commit red tests. Whole-run tests go behind `not(feature = "quick")`.
- No `cargo build --tests`; run named targets. No perf runs on amenable unless Erik asks.
- Logs go under `target/` or the default store, never `/tmp`.
- Persistent tracing, not temporary probes. `salsa::variants=debug` says why a result is not kept or not given back.
