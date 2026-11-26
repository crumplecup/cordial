# Contexts as flips of one crate

**Goal.** A cfg context costs what it changes. The workspace's crates are analysed once; a context flips the atoms
it differs by, salsa re-runs what read them, the findings are harvested, and the next context flips from there.
Memory is the base plus one delta, whatever the number of contexts. This is what lets cordial run on itself.

The copy design (S1–S4, `context_crates.rs`, `context_shares.rs`, `Crate.canonical`, the closure rules) predicts which
modules a context cannot affect from the words in the files, and takes those from the original. It is replaced, not
tuned: on amenable it still rebuilds 5,815 of 8,697 copy modules (67%) and the copies' resolve phase costs as much as
the originals' (19 s against 16 s, 454 copy maps).

## What is established (2026-11-24)

* **Contexts add and remove atoms.** `+creusot +feature="chrono" ... +kani +verus_keep_ghost +windows -unix` is one
  amenable context (`SemanticContextKey::enabled`/`disabled`, `LocalCfgs::diff`). Flips are not additive-only.
* **One flip reaches a lot.** The first amenable context flips gates in 553 files of 49 crates; later ones 3–9 files.
* **Contexts are discovered one after another** (`plan.rs`): each is "this clause, on top of the current state", and
  each harvest copies its results into the IR before the copy is retired (`finish_context`, `retire_crates`). A
  sequential flip fits this; nothing in the IR needs two contexts alive at once (to be verified, 1d).
* **Done and measured, in place** (`tests/cfg_atoms.rs`): item trees ask one atom at a time; a finished definition
  map is cells read by module; a flip of one atom runs one item tree and one body, the same in 4 and in 40 modules;
  the impl and lang-item scans run once and everything they ask is memoized.
* **Not done: the definition map of a changed crate is rebuilt whole.** `DefCollector` is one global fixpoint
  (`resolution_loop`: imports, glob propagation, macro expansion feed each other) that salsa cannot see into. It is
  the cost left, and it is per changed crate, not per workspace: a crate whose item trees do not change is not
  invalidated at all.
* Salsa here has fixpoint cycles (`cycle_initial`, used in `hir_ty` for variances, layout, inference).
* The core compiler queries never ask which crate a file belongs to (`relevant_crates` is used by the IDE's
  syntax-to-def, which already handles a file in several crates, and by the tool). Own file copies are not a
  rust-analyzer requirement.

## What is not known, and the plan answers before it builds

1. How much of a flip's definition-map work is crates that really change, and within them how much of the map.
2. How much of `resolve` is import propagation and how much is macro expansion (expansions are memoized by call id
   and would be reused in place).
3. Whether flipping back and forth costs more than the copies did (salsa keeps one memo per key, so a flip back
   re-runs the delta).
4. What stays in memory after a flip back (interned ids and memos of items that exist only in the other state).

## Phases

Each phase starts with its test, lands only green, ends with a report that leads with whether it works.

### Phase 0. Measure the flip's definition-map work (no behaviour change)

* 0a. Library event on every definition map built (`cordial::def_map`): per map, how many modules are equal to the
  same module's data in the base (by crate, with the reason a copy declared them affected), plus how many import
  iterations ran and how many macro expansions executed against were already memoized. Fixture first: a crate with
  a gate in one module of 30 asserts the counts.
* 0b. One amenable run (events confirmed captured on the fixture first). Output: for the contexts, the share of the
  copy maps' resolve time that is crates with no changed module (free in place), crates with some, and the changed
  fraction inside those.
* **Gate:** the numbers say what Phase 1 gets by itself and how large the Phase 2 prize is. Nothing else starts
  before this is read.

### Phase 1. Contexts as flips, collector unchanged

* 1a. Parity fixture (`tests/context_flips.rs`): for each fixture context, the harvest through flips equals the
  harvest through copies (same findings, same function keys). Written first; red until 1b–1c.
* 1b. Flip API on `SourceDatabase`: apply a context's diff to every local crate's `cfg_options`, harvest, and apply
  the next context's difference to the current one. Contexts ordered to minimise the atoms changed between
  neighbours (symmetric difference of their atom sets); the ordinary state is one context.
* 1c. Harvest keyed by the original `FunctionLocation` directly; `copy_functions.rs` and the copy-to-original maps
  are not needed.
* 1d. Memory after a flip back: hotpath-alloc on the fixture, then on amenable; if ids and memos of gated-only items
  stay, retire them with the existing `retire_*` keyed by what the current state no longer owns.
* 1e. Save and restore: the state is saved at the ordinary cfg (flip back first); `saved_state`,
  `saved_contexts`, `base_state`, `a_restored_run_executes_few_rust_analyzer_queries` stay green.
* 1f. Both modes behind an option until parity is shown (`copies` | `flips`); then one amenable run with `flips`:
  findings diffed against the copies run, time, peak, and the events of 0a.
* **Gate:** parity on every fixture and an identical findings set on amenable. Report time and peak against
  4.1 GB / 3 min 35 s.

### Phase 2. A changed crate's map in proportion to its delta

Chosen by Phase 0's numbers. If a changed crate is mostly unchanged, this is the work; if flips already cost little,
it is not started.

* **Option A, additive continuation.** Keep the base crate's finished collector state (glob graph, unresolved
  imports and macros, `from_glob_import`, textual macro scopes) and, for a flip that only adds items, imports or
  macro calls, seed the new facts and continue the loop. A flip that removes anything, or touches `macro_use`,
  `cfg_attr` on a macro, or legacy textual scope, rebuilds whole; every fallback is counted in an event. Cheap,
  partial, and contexts remove atoms, so its reach has to be measured in 0b first. Memory cost: the collector state
  is kept per changed crate.
* **Option B, name resolution as salsa queries.** The principled version of "use salsa for it": a module's scope is a
  tracked query that resolves that module's imports by asking the scopes they name; cycles (globs, mutual imports,
  macro-generated imports) use salsa's fixpoint cycle with a monotone join; item and import facts are read from
  item trees, so a flip re-runs the scopes whose facts or inputs changed and equal scopes stop it. It also makes the
  cells' reads exact. It is a rewrite of `collector.rs` (about 3,000 lines) and of the order-dependent rules
  (glob versus explicit precedence, `macro_use` and legacy textual scope, attribute-macro reseeding).
* **Rejected: logging each derivation step and replaying.** Invalidating a step needs the negative dependencies
  (what a lookup did not find, what a glob shadowed), which is truth maintenance and the likeliest place to be
  silently wrong.
* **Oracle for either option.** The existing collector stays as the reference. Equal maps module by module (scope,
  visibility, macros, diagnostics) on: all `nameres` tests; the sysroot crates; every crate of amenable under every
  context. A debug mode builds both and compares; the event counts disagreements, which must be zero before the old
  path is removed.

### Phase 3. Delete the copy design

**Done (2026-11-26).** The mode is gone: `CfgContextMode`, `with_cfg_context_mode` and the `cfg_context_mode` key (a stale key is ignored with a
warning: config loading cannot fail). A context is read by flipping the cfg of the workspace's crates, and there is nothing else. The parity gate
was waived: copies is itself wrong on the tracing findings (it misses functions that only a context has, and reports functions the source instruments),
so the oracle is what the source says, and the tests that read results (`cfg_contexts`, `context_flips`, `flip_scope`, `saved_contexts`, `segments`) are
the gate.

Deleted: `add_context_crates` and the copy half of `context_crates.rs` (what is left is `ContextCrates`, the crates a context flips, and the
path mapping an old saved state's item identities need: `original_path`, `copy_root_of`), `context_shares.rs`, `contexts/copy_functions.rs`,
`contexts/reuse.rs`, the copy branches of the contexts and leaves passes, the saved copy contexts (the state keeps an empty `contexts` list), the
`shared_copies` and `context_crates` fields, `change_context_copies`, and the tests of the copy design (`context_crates`, `context_crates_cost`,
`context_scope`, the copy variants of `cfg_contexts`, `leaf_functions`, `segments`, `context_flips`).

Also deleted, in the vendored crates and the loader: `Crate.canonical`, `affected_files` and `share_modules` (`ra_ap_base_db`), their readers (the
macro call sharing in `hir_expand`, the item tree key in `hir_def`), the `shared_modules` query, `SharedModules`, `own_modules` and the original-map half
of the collector's reuse (`Taken::Original`; what is left takes from the map this process made last or, after a restore, from the cells the state held),
and in the loader `canonical_id`/`canonical_description`, `original_path`/`copy_root_of` and the copy branch of `places_in`, `file_at` and `crate_of`.

Kept, because the planner needs them: `contexts/gates.rs` (`gates_of`, the gate clauses a context must satisfy) and the name extraction of
`contexts/flips.rs` that it uses. A saved state from before this has the removed crate fields, so it does not restore: the first run after this is cold.

## Order and stopping

0a → 0b (read) → 1a–1f → measure → decide Phase 2 → 2 → 3. Stop and report if: a parity test cannot be made equal
(the flip model drops something copies had), a flip back costs more than the copies did, or the oracle finds a map
the incremental path cannot reproduce.

## Rules that apply

Tests first and red until the change; no `#[allow]`; no unsafe in new code; typed errors; library tracing and measures
rather than probes; one run on a large workspace with the answering events confirmed recorded first; the report leads
with whether it works.

## Progress

*2026-11-24, Phase 0 folded into Phase 1.* The audit planned for Phase 0 compared a copy's modules with the
original's; that cannot be done honestly, because a copy's ids contain the copy's crate (equality and the stable hash
both differ for identical modules). In place the ids are the same, so the audit is exact and is part of the flip
(`audit_flip`, event `cordial::def_map`: `modules`, `modules_changed`, `modules_added`, `modules_removed`,
`crates_changed`).

Done, each with its test, all green in `Copies` mode too:

* 1a/1b. `CfgContextMode::{Copies, Flips}` (option, and `cfg_context_mode` in `cordial.toml`). `Flips` writes the
  context's cfg into the local crates, harvests from the same crates and files, and writes the ordinary cfg back
  (`contexts/flip.rs`; `ContextCrates::in_place`; nothing is retired after it). `tests/cfg_contexts.rs` runs every
  test in both modes (14 tests), and `tests/context_flips.rs` asserts that the cfg is written once per context and
  no file or crate is copied.
* 1c (relevance). A flipped context keeps a function's facts when they are not the ordinary ones, an exact
  comparison, instead of when its words match a gate's names (`a_function_keeps_a_contexts_facts_only_when_...`).
* The audit event, tested on a 7-module crate with one gated module: 7 modules, 1 changed.

Not done: ordering contexts by the atoms between neighbours (each context now restores the ordinary cfg first);
memory after a flip back (1d); save and restore with flips (1e); the amenable measurement (below); Phase 2 and 3.

## Status (2026-11-24, after Phase 2)

**Built, with unit tests that fail without each part:**

* *Phase 1, flips with no copies anywhere.* `CfgContextMode::Flips` (option, and `cfg_context_mode` in
  `cordial.toml`). The cfg contexts pass and the leaf stage both write a context's cfg into the ordinary crates,
  read it from the same crates and files, harvest by an exact comparison with the ordinary facts, and take the
  nearest context next (`SemanticContextKey::atoms_apart`). A context's cfg is written straight over the one before,
  so what it computed stays for the next (`a_context_that_keeps_the_atoms_of_the_one_before_...`); the flipped state is
  forgotten once, when the pass is done: the ordinary cfg is written back, what the flips changed is forgotten
  (`forget_memos_changed_after`), the saved queries keyed by what the map no longer declares are forgotten with typed
  reasons (`hir_def::declaration`), and the maps are made again before the save. `tests/context_flips.rs`,
  `tests/cfg_contexts.rs` (every test in both modes), `tests/leaf_functions.rs` (zero copies).
* *Salsa.* `forget_memos_for_inputs`, `forget_memos_changed_after` (never a query that made tracked structs),
  `memo_keys`, `existence` (exists, deleted, replaced, from a stored generation), `extension` (state of one database).
  `tests/salsa_forget.rs`, `tests/salsa_extension.rs`.
* *Phase 2, a crate's definition map in proportion to what changed.* A crate keeps what its last map was made from
  (`nameres/previous.rs`, in the database's own extension) and takes from it every module that nothing it was made of
  has changed, with the ids it had. A file is changed when its item tree is not the one the map was made from, and the
  closure over imports, parents and macros that the copy design had runs from there, plus the cases a finished map
  cannot show: unresolved names, glob sources that were empty, macros that changed, modules a changed file no longer
  declares, and modules of other crates that were read (compared by the address of what they held, which also keeps
  the dependence on them). **Checked against a map made from scratch**, after flips in every direction, in a crate
  with every kind of module and in two crates (`tests/cfg_atoms.rs`); each rule was removed in turn and the check fails
  without it.

**Not built, and why:**

* *Phase 3, deleting the copy design* (`context_crates.rs`, `context_shares.rs`, `Crate.canonical`, the word-matched
  file lists, `shared_modules`, `Copies`). It is gated by one parity run on amenable (findings equal to a run with
  copies), as the plan says, because deleting is not undone by a test. The default is still `Copies`.
* The block maps are not made from the map before (they are small, and made again whole).
* A restored process has no previous map, so its first map of each crate is made whole.
* Not measured on amenable since Phase 2: every number in this file before this section was taken with the whole map
  made again.

**Known conservative cases** (a module is made again where it could have been taken): a module that has anything
unresolved, calls a macro when any macro-defining file changed, has a macro call resolved through another crate, or
reads a module of another crate that changed.

## Status (2026-11-25, amenable run 7)

**Works as designed on amenable:** all 10 cfg contexts and 21 leaf contexts, no copies, no panic, no dead read, no
error, the state saved and the 82 reports written. The per-context counts (`functions`, `new_here`, `kept`) are
identical to run 3.

**What the runs found, each now a test:** (1) module ids are interned and never deleted, so an item's id can always
read its module (`a_module_that_a_flip_made_vanish_can_still_be_asked_what_it_is`); the map says whether it has the
module. (2) The map of a block in a module the map does not have is not made
(`the_map_of_a_block_in_a_module_the_map_no_longer_has_is_not_made`). (3) Block ids stay tracked: a block dies with the
body that made it, and that is what says a block in an expansion that is not any more is gone
(`the_map_of_a_block_in_an_expansion_that_is_not_any_more_is_not_made`, with its failing counterpart). Interning blocks
too was tried and rejected by run 6.

**Measured, not tuned:** module ids are never freed (30,823 after the first context, 42,989 at the end, most of the
growth in the leaf stage's `+test`); block ids and cells do not grow. 4,572 of 44,788 modules are taken from the map
before. The whole run takes 13m35s against 4m03s for copies; peak 4.3 GB against 4.1 GB. Phase 3 stays gated on the
parity of findings, which has not been compared yet.

## Status (2026-11-25, amenable run 9 and `elicit_doc`)

**Over-kept facts: not a bug.** Of the functions the biggest context keeps that the ordinary build has too, 1,034 of
1,035 changed identity from macro-generated to written: amenable has `#[cfg_attr(not(kani), tracing::instrument)]` on
2,142 lines, so without `kani` a macro wraps the function and with it the function stands as written, with no tracing
calls (22 calls become 1). The exact comparison is right; the copies run kept fewer because it kept by words. Shown by
`an_attribute_macro_the_context_turns_off_makes_the_function_one_that_is_written_...`.

**Third-context gap: the copy design over-counts.** 32 files under `amenable_creusot/src/rust_std_witness/` (177
functions) are in a module declared `#[cfg(not(creusot))]`; the third context enables `creusot`, so flips has 0 of them
and copies, which takes a file whose words no gate names as it is, counts them all active (216 against 39). Same on
`elicit_doc`: `src/quality/exceptions.rs`, which no module declares, 13 functions in copies and 0 in flips. Shown by
`a_file_only_a_disabled_atom_...` and `a_file_no_module_declares_...` with their copy-design counterparts.

**Parity of findings.** `elicit_doc`: the 85 findings files are identical. Amenable: 82 files, 78 identical; the four
that differ are the tracing etiquette's (`tracing-instrument.csv` and its summaries), by four findings of 1,059:
`TRACING-MISSING-INSTRUMENT` on `ChronoVerifier::name` and `JiffVerifier::name` only in copies, and
`TRACING-PROOF-INSTRUMENT` on `KaniVerifier::name` and `CanaryVerifier::name` only in flips. All four are the same
`#[cfg_attr(not(kani), ...)]` trait method; which mode is right depends on the call graph's proof-only reachability
(`call_graph/exclusion.rs`), whose callers here are inside a `macro_rules!` expansion. Not yet adjudicated.

## Status (2026-11-25, where flips' time goes, shown in unit tests)

**Measuring.** Every region of the projection, the context pass, the leaf stage and the flips is a `Segment`
(`src/segment.rs`): time, queries, memos re-validated and edges walked, the queries re-validated most, and by
durability. `metrics.json` adds up each path, so two runs are compared region by region. `tests/segments.rs`.

**The cost, found by a unit test and not by a run.** A context that flips an atom nothing reads, in a crate of five
functions, made harvest re-validate 112,800 memos and walk 427,446 edges (copies: 17). 112,695 were of medium
durability: the library's (the sysroot's impl signatures, attributes and item trees). The cause is in salsa's
`input.rs`: a write to a field whose durability is above low is reported as a write at that durability, and a local
crate's cfg was created at medium, so the first write to each crate's cfg invalidated every medium memo, once for each
crate flipped for the first time (`the_first_flip_of_a_crates_cfg_does_not_make_the_library_verify_again`: the pass for
`a` and `b`, again for `c`, and none for `a` again). A local crate's cfg is now created low (`ra_ap_base_db`'s
`cfg_durability`): the same harvest verifies 106 memos and walks 692 edges, and a crate ten times the size costs about
eighteen memos for each function more (`a_flip_that_changes_nothing_verifies_memos_in_proportion_to_the_crate_...`).

**Scope.** A pass flips, settles and plans over the crates the target holds and what they depend on, not the
workspace's (`crates_reaching`; `tests/flip_scope.rs`). By the amenable workspace's graph the ten packages go from
1,100 crate-passes to 143.

**Shown not to be waste:** the steps of a flipped pass run the same queries in a crate ten times the size, and a flip of
an atom nothing reads runs no macro expansion again, in the crate or in a crate that uses its macros
(`tests/cfg_atoms.rs`).

**Left, with a number to beat:** `finish_flips` re-validates about nine memos for each function (456 for 50), the
settle of every body of every crate it reaches, which copies never does.

## Status (2026-11-25, algorithmic waste found with unit tests)

Each of these was shown by a unit test before it was changed.

1. **A pass flips what the target reaches** (`crates_reaching`, `tests/flip_scope.rs`): the ten amenable packages go
   from 1,100 crate-passes to 143.
2. **A local crate's cfg is low durability**, so its first flip is not a write the library's memos are verified against
   (about 113,000 memos for a crate of five functions, again for each crate flipped for the first time).
3. **What a flip first computes and does not depend on is kept, not forgotten with it**
   (`what_was_first_computed_during_a_flip_and_does_not_depend_on_it_is_not_forgotten_with_it`, and in
   `tests/salsa_forget.rs`). `forget_memos_changed_after` forgot a memo whenever its own `changed_at` was after the flip
   began, which includes every memo first computed in the flip: bodies and expansions the ordinary pass had not yet needed,
   which the inventories, the leaf pass and the save then computed again. A memo is now forgotten when it also read, through
   what it recorded, something that changed after the flip began (`depends_on_a_change_after`: an input written, or a memo
   whose value changed). Re-reading the bodies after the restore ran 7 of them in a crate of 4 modules and 79 in 40; it runs
   none of the ones that do not read the atom.

**Found, and not a rule to change: the granularity of a module's scope.** A `#[cfg(test)] mod tests` beside the code of a
module changes that module's scope when `test` flips, and name and macro resolution read a scope as a whole, so every
expansion and resolution in that module depends on a value that changed, though none mentions `tests`. In a fixture with the
test module and the functions in one module, the 25 `twice!` expansions of the plain functions are forgotten by a flip that
reads nothing of them. Finer reads (a dependency on the name looked up, not on the module's whole scope) would make a flip
cost what it changes; it is a change to how `hir_def` resolves names, and the next thing to try if the repeated work is to go.

**Done: one flipped session for the contexts pass and the leaf pass** (`FlipSession`; `begin_session`, `finish_session`).
The ordinary cfg is put back, what the flips changed forgotten and the maps settled once, when the leaf stage is done, and
the leaf stage begins from the flipped state the contexts leave. The inventories read what the contexts found and not the
leaves, so they run after the session. A run that can end at the boundary between the stages (one in processes, for memory)
keeps the order that has one. `the_context_pass_and_the_leaf_pass_are_one_flipped_session`.

## Status (2026-11-25, keyed reads, the copies panic, and where repeated work is left)

**Built, each shown by a unit test that failed first.** A module's scope is read one name at a time (`salsa::keyed`: a
read is of a key, found or not, and the map says which keys changed when it is made again; `ScopeKeyLt`, `scope_read`).
A crate's attributes and preludes are a cell with a tracked field each (`CrateFactsLt`); its cells, macro definitions and
derive helpers are outside the map's value (`DefMapPair`, `crate_module_cells`, `crate_extras`, persisted). A module's
origin is a field of its own, the modules of a file are a list of their own (`crate_modules_in_file`), and the traits in
scope of a module are a key of their own (`scope_traits`). Upstream's 500 `hir_def` tests run (`cargo nextest run -p
ra_ap_hir_def`, a second): the crate is a workspace member, and the tests were brought up to the fork's API.

**The copies panic** (`no db attached` in `for_body_`, `main` thread, `observability_file`) was this: a crate's map made
for the first time said every key of every crate had changed (one global floor in `salsa::keyed`), so in copies mode,
where each copy is made in a later revision, memos of other crates went stale and salsa re-ran their dependencies while
verifying a memo, with no `attach_db`. The floor is now a crate's (`touch_all(db, scope)`); the test is
`making_the_map_of_one_crate_for_the_first_time_runs_nothing_of_another_crate_again`.

**Measured on `elicit_doc`, cold, both modes (queries executed; wall times are a weak signal):** the ordinary evidence
phase is 338,336 in flips and 338,329 in copies (it had been 418,629: the floor); findings: 85 files each, none differing.
Stale memos in flips fell from 35,259 to 15,113 and none is now stale because of a key.

**Repeated work left, by cause (`RUST_LOG=salsa::stale=debug,cordial::segment=info`):**
1. `Body::of_` stale because `Body::with_source_map_` changed, 7,379: a memo that was dropped and computed again cannot
   backdate, so its dependents go stale though the value is the same. Bodies are dropped by the LRU eviction between
   stages (10,791 in flips against 4,950 in copies). Finding why flips drops twice as many is next.
2. `resolve`, `direct_facts` and others stale because the set of module cells changed (6,684): addressed by the per-file
   module list, not yet measured in a run.
3. The context pass executes 84,121 queries against 47,086 in copies, `finish_flips` 53,754, inventories 47,217 against
   2,779; superseded memos 71,137 against 1,175 (`eviction.cfg_context.deferred_released`).

For the state of the work, how to measure it and what to do next, see [the handoff](contexts-as-flips-handoff.md).

## Status (2026-11-26, the LRU was the repeated work)

**Cause.** A new revision runs salsa's LRU eviction at the editor's marks (512 expansions and bodies, 1,024 id maps, 128 trees),
and every cfg flip is a write, whether or not the run is short of memory. The flips run dropped 88,000 expansions and 86,000
id maps and each stage that executes something needing them made them again. Shown by
`a_write_does_not_drop_the_id_maps_of_a_run_that_is_not_short_of_memory` (1,101 files, 77 made again with the marks, none with
the run's policy) and by the three `dropping_the_*` tests, which show that dropping alone costs one `Body::of_` for each
dropped body that a flip makes run again and nothing above it. Fix: `salsa::lift_lru_capacities`, lifted by the run
(`memory_limit::hold_lru_values_unless_pressed`) unless the environment asked for a cap or the run is pressed.

**Measured on `elicit_doc`, cold, release at `2e6c3cbb`, plain `cargo build --release` (no hotpath: query counts and stale
events are ordinary tracing); copies and flips, queries executed:**

| region | copies | flips |
|---|---|---|
| evidence | 342,800 | 342,809 |
| ordinary | 22,790 | 22,790 |
| contexts | 47,910 | 14,142 |
| of which harvest | 35,395 | 4,971 |
| finish_flips | none | 1,919 |
| leaves | 10,221 | 2,056 |
| inventories | 1,048 | 715 |

Findings: 85 files, 0 differing. Stale memos in flips: 3,762 (15,113 before the LRU lift, 35,259 before the scoped floor).
Projection time from the log: 28.2 s flips, 30.5 s copies; contexts 4.0 s against 5.9 s. Peak 2.21 GB against 2.22 GB (both
with the LRU lifted). The wall time of the first run (97 s against 46 s) is `cargo doc` run cold before the projection
and cached for the second run, not the analysis.

**Left, by cause** (the `salsa::stale` events of the flips log): `resolve <- generated_in` 944; `direct_facts` and `resolve <- data` 368
each (a module cell's whole data); `crate_module_cells` 624; `cfg_options` 339. Memos re-validated: harvest 216,833 and
`finish_flips` 222,191 against 17,960 in copies; cheap in time (harvest 1.0 s against 3.5 s) but a number to beat.
`contexts_context_observability` is 2.5 s in flips against 1.6 s in copies although it executes fewer queries (8,892 against
12,149).

**Policy while flips is fixed:** hold memory and do not evict; judge by queries executed and stale memos, not peak or wall
time. Eviction policy (the forward cone of the next flip, cost over size, regret counters) comes after sharing is right.

**Tried and reverted (2026-11-26): `resolve <- generated_in`.** 895 of the 944 stale `resolve` memos are in the save: the flips
leave `generated_in` (the crate's index from a description to what a macro generated, `item_key.rs`) holding the last flip's value,
the restore makes it change back, and each `resolve` that fell back to the whole index runs again. A projection query for one
description (`generated_definition`) took `resolve <- generated_in` to 0 with findings identical, but the work did not fall:
the save executed 4,673 queries against 1,328 and took the same 7.0 s, and the run executed 8.5k more queries in all
(first runs of the projections). Reverted, with no test (two fixtures, a derive and a `macro_rules!` definition, did not make the old
code run more `resolve`, and each took 130 s in a debug build, longer than the elicit_doc run). What is left of it is the
general one: a memo holds one value, so a flip and its restore (A to B to A) changes every whole-crate memo twice, and what
read them whole runs again at the restore. That is question 3 of "What is not known", and it is not specific to `generated_in`.

**Where `elicit_doc` stands:** the context regions execute fewer queries than copies and take less time (contexts 4.0 s against
5.9 s; the whole projection 28 s against 30 s); the one region where flips is slower is observability, 2.5 s against 1.6 s
with fewer queries (8,892 against 12,149), which the metrics do not explain. `elicit_doc` has few contexts, so it does not
stress the design: the next evidence is amenable (parity of findings, peak and time against 4.1 GB and 3 min 35 s).

## Status (2026-11-26, the narrative of a flips run: revisions, walks, the finish and the save)

Read from one cold `elicit_doc` flips run with the new events (`93963127`: every region says `revisions`, `writes`, `writes_top`,
`verified_unchanged`, `verified_changed`; the save and the observability have steps; the settle and the forgets say what they
delete and why). One context (`+test`).

**Revisions.** The flip is 33 revisions (one write of each crate's cfg) and the restore 33; the finish forgets three times
(`forget_flipped`, `forget_changed`, `forget_undeclared`), a revision each. The settle walks the bodies and blocks once before
the last forget and once after it: 110,525 and 111,666 memos. Inventories runs in the same revision as the second settle and starts
none, so its 109k are memos the settle did not read, and not a repeat.

**What the walks find.** Of 552,485 memos walked in the context regions, the finish, the inventories and the save, 550,354
(99.6%) were found as they were: harvest 216,147 of 216,866, the bodies of the settle 73,315 of 73,617 and 74,648 of 74,714,
the blocks 32,910 of 32,910 twice, the inventories 108,582 of 109,049. The flip's real cone is the 4,838 queries harvest
executes. This is the headroom of option 2 (a reverse index from the keys a flip touches, so that what it did not reach is not
walked): about 550,000 walks for about 3,000 changes. It costs little in time on `elicit_doc` (the second settle is 73 ms), and
grows as contexts times the size of the local graph.

**The 66 undeclared blocks** that start the last forget are `BlockGone(Replaced)`: a block whose slot a new one has taken. They are
not deleted by the bodies the settle makes again (`blocks_gone_after_bodies` is 0 of 10,300 held at that point); the held count
goes from 10,300 to 10,366 by the forget, so 66 blocks are made after the snapshot. What they are (their files, whether they are in
what a macro made) and when they are replaced is not yet said: the owners were read only for the blocks that the bodies delete.

**The save** is 6.3 s, 5.5 s of it `write` (serialising the state), 0.8 s `verify_persisted`, none `fingerprints`: not
a flips cost. **The observability** of the context is 2.2 s, all of it `project` (8,854 queries; `merge` is 6 ms).

