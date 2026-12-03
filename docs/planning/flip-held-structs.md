# Flip-made structs keep their ids

**Status:** step 1 committed (2026-12-03), with 211 correctness and flip tests passing and no dead reads. Steps 2 and 3 and cause 1 are not
started. `tests/untouched_crate_after_an_edit.rs` is untracked until it passes.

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

## Measured on the reproduction

| `tests/untouched_crate_after_an_edit.rs`, executions in the flips after an edit to `app` | 3 modules in `base` | 9 modules |
|---|---|---|
| Before | 185 | 267 |
| After step 1 (cause 2 fixed) | 162 | 174 |
| After cause 1 (impl key describers) | 153 | 165 |

No refusal on `crate_module_cells` is left, and no result is refused for reading a key (`describe_impl_keys` in
`vendor/ra_ap_hir_ty/src/method_resolution.rs`; test `what_read_the_impls_by_key_in_a_flip_is_given_back_to_the_next` in `cfg_atoms`).

**What still grows with the untouched crate** is one execution a module each of `places_in` and `HirFileId::ast_id_map_` in the context
pass. `direct_facts` is also not kept six times: it reads `extern_prelude_lookup`, which gives no number at capture.

### Why those two still grow (examined 2026-12-03, no change made)

Both are asked for by no query, in `contexts/context/harvest`: the host asks. The harvest (`src/loader/database/contexts/pass.rs`) walks
every file a context reaches with plain host code (parse, `sema.to_def` per function, evidence, places), and keeps a file's reading only in
`FileResults` (`contexts/file_results.rs`), a table in memory that is shared by the contexts of one run and gone with the process. So every
run walks every reached file again. `places_in` and `ast_id_map` are only what that walk needs that is not saved; the walk is the cost. The
leaf pass (`contexts/leaves.rs`, `read_leaves`) has the same shape.

In the release record of 2026-12-02 (amenable) the harvest was 6.1 s after a one-line edit and 21.7 s after an edit in `amenable_core`, and
the leaf reading 6.1 s and 17.6 s.

**Proposed, not agreed:** make a file's reading in a context a saved query keyed by (file, what of the context reaches it), reading only
through salsa. Kept results then give it back across runs as they do anything else a flip computes. The reading holds host graph node ids
(`FunctionReading::node`), which are not stable salsa values: the query would have to say functions by their place in the file and the host
map them to nodes. Saving `places_in` alone would not remove the walk.

Also open: `direct_facts` is not kept six times, reading `extern_prelude_lookup`, which gives no number at capture.

## Decision (Erik, 2026-12-03)

Keep flip-made structs allocated and give a later flip the same ids. Under RAM pressure, write to disk rather than evict ("cache instead of
crash"): cordial has over 80 feature flags, so state spaces multiply. Do not rush to evict, which risks recalculation cycles. Restore ids
and reuse state.

Order of work:

1. Keep the structs and their ids (in progress).
2. Make kept results spill under memory pressure, as memo values do. Today `spill_persisted` walks memo slots only, so kept results stay in
   RAM. RAM held by this state has not been measured.
3. Spill the data of the structs themselves.

## Step 1, as built

In `vendor/salsa/src/`:

- `function.rs`, `function/execute.rs`: `held` (per maker key, the `(Identity, Id)` of structs a flip is why it stopped or started making,
  saved as `held:{key}` entries); `delete_of_stale` (while a layer is recorded, stale structs are held and not deleted; after, held ones are
  not deleted); `take_replaced_struct_makers` holds what the flip's memo made and the ordinary one did not; `held_of` seeds a run.
- `tracked_struct.rs`, `tracked_struct/tracked_field.rs`, `ingredient.rs`: a held struct its maker's run did not make is **dormant** (saved
  with the slot, cleared when made again). Dormant answers as deleted to `fingerprint` (kept results), to field verification, and a read is
  logged under `salsa::dead_read`. Without it a kept handle to a held struct was given back after its maker had stopped making it: a wrong
  answer, caught by `a_kept_result_that_is_a_handle_to_a_struct_since_replaced_is_not_given_back`.

The saved format of tracked struct slots changed (the dormant flag).

Found by the correctness set (16 dead reads, 5 wrong answers in `flipped_maps_parity` and `context_flips`): `seed_previous_maps` builds the
previous definition map from every module cell salsa lists (`live_struct_ids`), and dormant cells were still listed, so a context-only
module's stale data was seeded. Dormant structs are now left out of `entries()`. Test:
`a_struct_only_a_flip_makes_is_not_listed_once_the_flip_is_out`. Any other host code that enumerates structs has the same obligation.

Verify with: `cargo nextest run --test salsa_variants --test salsa_lazy_save --test salsa_unchanged --test salsa_flatten --test
salsa_memo_layer`, then the correctness set and the slow flip files under `--profile slow --no-default-features --features full`.

Still open from step 1:

- No test makes a module **disappear from a context** between runs; a held cell for it stays allocated and dormant. The risk named for this
  design (cordial deletes flip-only cells on purpose in `settle_flipped_crates` so vanished block modules can be told) showed only as the
  seeding fault above in the existing suites.
- Held structs are never released. Cleanup belongs with the kept results' (open item 4).

## Working rules that matter here

- Reproduce in the smallest test first (salsa or definition map, under a second) and see it fail before fixing.
- Never commit red tests. Whole-run tests go behind `not(feature = "quick")`.
- No `cargo build --tests`; run named targets. No perf runs on amenable unless Erik asks.
- Logs go under `target/` or the default store, never `/tmp`.
- Persistent tracing, not temporary probes. `salsa::variants=debug` says why a result is not kept or not given back.
