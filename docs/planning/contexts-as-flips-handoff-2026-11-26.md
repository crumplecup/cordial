# Contexts as flips: handoff, 2026-11-26

Supersedes the status sections of `contexts-as-flips-handoff.md` (2026-11-25). Read `contexts-as-flips.md` for the plan and
`CLAUDE.md` for the rules. This file is what a new agent needs to pick up the unfinished work without repeating this session.

## Update (2026-12-02, later): the flip in after a restore, from the map the flip made

What was left of the flip in after a restore (the parse, the ast ids and the item tree of each expansion, about 40% of cold amenable's flip in) was the collection of the flipped map, which reads the expansions of the macro calls that only the flip declares. A flip's map is now kept, and the next process makes the flip from it.

* `ra_ap_hir_def::nameres::{begin_flip_pass, capture_flipped_maps, install_flipped_maps, export_flipped_maps, import_flipped_maps}` (`previous.rs`). At the start of a pass the ordinary modules of each crate are noted. At the end of each context the map each crate made is kept as that context's: its `Record` (see the first update of the day) and the data of the modules that differ from the ordinary ones. They are saved with the state (`flipped-maps`, beside `expansions`), taken up at a restore, and installed at the flip in of the same context: the crate's next map takes from them the modules nothing it was made of has changed, as against the flipped map and not the ordinary one. What the keys say changed is still said against the ordinary map, which is the one the memos hold.
* `tests/ra_def_map_storage.rs`, `a_flip_in_after_a_restore_does_not_expand_again_what_the_flip_made_when_its_map_is_installed` (60 ms, a real save and restore, the map through its bytes): the flip in makes the expansion, ast ids and item tree of each of 12 calls without the map, and none with it. `tests/reached_files_after_an_edit.rs`, `what_only_the_context_makes_and_is_saved_is_not_made_again_by_the_run_after_it`, through the pipeline: the run after makes none per call.
* What decides what a map can take (`shared.rs`): the root's own items are always collected, a module that defines a macro is always made again, and so is one that inherits the textual scope of a macro defined before it. The calls have to be in a module that does not, which is the usual case for the calls of another crate's macros and for derives; a crate that defines `macro_rules!` in its root and calls them from its modules makes those again.
* The keys of the functions only a flip declares (`FunctionKey`, `key_of`) are no longer built to be forgotten: building one reads the function's source, which for a method an expansion made is a parse of the expansion, and it was the last parse the flip in made. They are kept with everything else the flip made. The wide sweep (85 tests: saved contexts, incremental scaling, the restored runs, flip parity, retention, segments) passes with them kept.

Not done: a run of amenable, which is where the number to read is (the contexts' `executed` after an unchanged run, the size of `flipped-maps`, the time of the second save); the memos of a layer that read an atom and that the flip made (they leave their slots at the flip out, and are not saved); and the second save's gate, still a measure and not a derivation.

## Update (2026-12-02): memo layers, the first experiment (one test, 0.6 s)

The flip's cost at the flip out and at every flip in after the first comes from one fact: a memo has one slot, so a flip overwrites the ordinary value and the flip out forgets what it made, and what read it is made again. Salsa already keeps a replaced memo alive until the next revision. `Database::record_memo_layer` keeps it, as it was and with its own header, instead; `end_memo_layer` puts those back and gives back what was in the slots (the flipped state's) as a `MemoLayer`; `swap_memo_layer` is the same swap in either direction. The atom's own query runs again after the cfg is written, finds the same value, and early cutoff keeps everything that read it valid as it was: nothing is made out of date by a header that is changed. A memo that made tracked structs is not kept (what it made is deleted when it is replaced), and is made out of date at each swap instead, so that it runs against the state swapped in: without that the map kept its flipped value and looked valid, which the first version of the test showed.

`tests/cfg_atoms.rs`, `a_flip_kept_as_a_layer_is_swapped_in_and_out_without_running_what_it_changed_again`: files that each have an attribute macro, a function and an impl that `kani` changes. Executions at the first flip in, the flip out, the second flip in and the second flip out: forgotten (today) 183, 50, 50, 50 for 12 files (about four a file); as a layer 183, 2, 2, 2, and 543, 2, 2, 2 for 36 files. What each step reads (the item trees, what the map declares, the macro calls of the impls) is the same kept as forgotten, and the ordinary state and the flipped state each come back exactly.

What is not shown: the layer in the pipeline (`finish_flips` still forgets, and the pass flips in place); saving a layer in the state and loading it in the next process, which wants the ids of what it holds to mean the same there (persistent ids, content-addressed and remapped when a layer is loaded, from the `StableCx` hashes that exist); the memory a layer holds (the replaced memos of what a flip changed, which is the delta and not the workspace); and whether the 2 executions stay 2 when the flip changes a crate's map in many modules, where the struct-making memos run again.

## Update (2026-12-01, last): the flip in is saved, as a diff, when what the flips kept outweighs the files they reached

The one `save_state()` is before the contexts flip (so that a run that fails in them still leaves what it had), so no saved state ever held what only a flip makes, and the keeping below was inert. There is now a second save, `save_state_after_the_flips` (`projection.rs`, after `project_after_ordinary`): the ordinary cfg is back, the maps are settled, the record of each crate's map is made again (`prime_crate_records`), and what the first save wrote is the last state this one links unchanged chunks from (`Previous` is set from the manifest the first save wrote; the chunk plan of the state restored from had said chunks the first save replaced, which failed the save). It is a diff: on the fixture, 28 chunks written and 296 linked, and the save of the run after wrote one chunk.

When: only if `kept_from_the_flips` (the items only a flip declared, kept at the flip out) is more than `files_reached_by_the_flips`. The save verifies every persisted memo as of now, which runs again, for each file the flips reached, what their flipped values made out of date (about seven queries a file, among them `StructSignature`): a crate whose flips declare one gated function in a crate of many files would pay that for nothing, and `reached_files_after_an_edit`'s budgets said so. The rule is a measure of that trade and not a derived one; if it is wrong in a crate, the log says `declared_only_flipped_and_kept` and the files read of each context.

What it does, in `tests/reached_files_after_an_edit.rs`, `what_only_the_context_makes_and_is_saved_is_not_made_again_by_the_run_after_it` (one file, 12 macro calls only the context declares, a run and the run after it with nothing edited): the contexts of the first run execute `expand_pure_macro_of`, `implitems_of` and `macro_arg` 12 times each, the second run's none. What the second still executes is what is not persisted: the ast ids, the item tree and the parse of each expansion's file (three queries a call, and `real_span_map`). On amenable that is the 40% of the flip in's 370,000 that this leaves (about 140,000).

Not run: amenable. The number to look at there is the contexts' `executed` and the size and time of the second save (`save_after_flips` segment); the cold run's one save was 13.5 s for 395 MB, of which a second is a diff.

Also fixed on the way, and worth knowing: a file the context does not read is skipped, and nothing registered its functions as call targets, so a gated function's call into one made no edge (`context_reuse`); the record of what a map was made from was made by every map a flip made (27 verified edges a file where 24 are allowed) and is now made when a save is prepared; a test that loads a project builds the base state in-process in debug if it is stale (an hour), and `cordial base build` in release makes it in 8 s.

## Update (2026-12-01, later still): the flip in, what it is, and what keeping it does (two tests, 67 ms)

What the contexts of a cold run of amenable execute (`projection/contexts`, 370,048): about two thirds is the expansion of the macro calls that only a flipped atom makes (derives, attribute macros, macro calls under `cfg`), and what is made of them: the expansion, its parse, the ast ids and item tree of the expansion's file, `attr_flag_bits`, and the impl queries of the impls they make. None of it is kept, so every run after a restore does it again. Why it is not kept: a flipped value is forgotten at the flip out (`forget_flipped`, `forget_changed_since`) so that the saved state is the ordinary one, every persisted memo of it can be verified, and no memo is verified against a module the ordinary cfg does not have.

`tests/ra_def_map_storage.rs`, `what_only_the_flip_makes_*`, in a real save and restore: what the first flip in executes (82, 84) is what the flip in after a restore executes when it was forgotten (82, 86), as the blocker says. Kept in the saved state (not forgotten at the flip out, the maps settled before the save as a pass settles them), it is 50 when the flipped-only macro calls are in a module the ordinary build has, and 62 when they are in a module only the flip declares: no panic and no hang at the save or the restore in either. What stays is what is not persisted: the parse of the expansion, the ast ids and the item tree of its file (`macro_arg` goes with the expander, which is kept), which the collection of the flipped map reads; and, in a module only the flip declares, the items of its impls, made out of date by the module's cell being made again. Ids need no work: `MacroCallId` and the module and impl ids are persisted interned values that are never deleted.

For amenable that is the persisted share of the flip in: `expand_pure_macro_of`, `attr_flag_bits`, `implitems_of`, `impl_self_ty`, `impl_trait` and the impl signatures, about 60% of the 370,000. The other 40% is the parse, ast ids and item tree of each expansion, which want those queries persisted (item trees have no serde) or the flipped map persisted per context.

Not done: the change in `flip.rs` (`finish_flips` forgets what only the flip declares: keep it), and a run that shows it, which starts from the base state, which is made again (the layout changed).

## Update (2026-12-01, later): the blockers that are left, each as its smallest case

1. **An edit to one file, in a process that took up the saved state, lowered the item tree of every file of the crate. Fixed (`adaeb881`).** The previous map was recovered from the cells as modules only, and the map was collected from nothing; the reuse of unchanged modules (`Built`, `changed_files`, which compares the address of each file's item tree) belonged to a map made in the same process, and comparing needed the tree. The state now holds, beside the map, a `Record` of what it was made from (`previous.rs`): a hash of each file's item tree (`file_item_tree_stamp`, a persisted query of its own, so that what asks is told by a memo that keeps what the lowering read and the tree is not lowered when nothing it read changed), what the modules read and did not find, the modules of other crates they read by a hash of what each held, and what the map said of each module. It is read before anything is written (`crate_record`, in `seed_from_cells`), the first map of a crate made in the process takes from it the modules nothing has changed, and the trees of the files of the modules taken are carried and not lowered to be recorded again. The record is made for the crates of the workspace only. The smallest case is `tests/ra_def_map_storage.rs`, `an_edit_to_one_file_after_a_restore_lowers_the_tree_of_that_file_and_of_no_other`, in a real save and restore, 47 ms: the trees lowered after the edit are 2 over 4 files and over 16 (the root's and the edited file's), where they were 5 and 17; its pair runs the same with nothing taken up and says every file's is lowered.
2. **The flip out lowers the item tree of every file the context reached again. Not fixed, and small at scale.** What was forgotten of the flipped state, so that it is not saved, is made again for the ordinary build, because the memo holds one value: the flipped one replaced the ordinary one. In cold amenable it is 3,665 of the item trees lowered (the ordinary build 78,499, the contexts 46,010, the leaves 8,961). Keeping the ordinary value through the flip is a second memo for each state (the copies of the first design), or a cache of trees by the text and the atoms each read, validated on use; neither is justified by 3,665.
3. **What is large at scale is the flip in**: 46,010 trees in the contexts of a cold run, most of them the trees of expansions (a `HirFileId` is a macro file too) that a flipped atom changes, and the same again every run after a restore, because the flipped state is not saved. That is the design of the flips, and the question for it is whether a state keeps what a context made.

Not verified with the standard library's base state: the tests that start from it (`reached_files_after_an_edit`, `incremental_scaling`, `restored_derive_evidence`, `saved_contexts`, and others) were not run after the record was added, because the saved layout changed and the base is made again the first time one of them runs. That run is long (it made no progress that I could measure in 1 h 14 min, before the record was limited to the workspace's crates), and it is not a repro of anything.

Not reproduced: `impl_self_ty_with_diagnostics` made out of date by a `keyed` read (3,754 in cold amenable, and 3,750 of `impl_trait_with_diagnostics` after it). It wants a fixture where a feature adds an item that an impl's self type is named through.

## Update (2026-12-01): what a run after an edit still re-reads in the files it reaches, from unit tests and not from a measurement

`tests/reached_files_after_an_edit.rs` runs the same edit over 12 and over 36 files that a context reaches and the edit does not, and reads what grew (executions by query, in a process that took up the saved state). Each shape below is a test.

| Shape | What grew per extra file before | Cause | Done |
|---|---|---|---|
| `#[cfg_attr(not(kani), tracing::instrument)]` on functions | 26 queries | `AttrFlags::query` was a query that read the cfg atoms of every `cfg_attr`, so what asked for the flags depended on the atom | `attr_flag_bits`, persisted, on the bits: what asks depends on the answer (`2f4e9bdc`) |
| the above, with `#[cfg_attr(not(kani), derive(..))]` on a type and a function that compares it | 46 | A restored process had the cells of each crate's impls and nothing that remembered the impls they were made from, so the first cell it made said every key had changed. And the key of a trait (the crate has some impl of it) was read by every body that asked of any type | The impls of the cells are taken up when the state is restored, as the maps' are; the trait's key is not read or touched (`b92cc553`) |
| the above | 3 signatures and 3 expression scopes | The path of an attribute (`tracing::instrument`) was resolved from inside the function it is on, which runs the function's signature and the scopes of its expressions, for every function of every file the context reaches | Resolved from the scope that holds the item (`227f608f`) |
| a module that only `kani` declares | none | The owner table is read by key | Nothing more than one query for each file beside it |

What a reached file still costs, which is what reads the atom and not what is beside it: the item tree three times (`file_item_tree_query`), the flags of its attributes four to six times, the declarations of its module twice, the parse, and the facts of the file for the context. The function that compares runs once in the ordinary build and once in the context, which is right.

Not done: the item tree, the flags and the declarations run for each state the file is in (the flip in and the flip out), because the value of the one is replaced by the other; a reading of a file for a context that is kept across runs. They are five or six queries for each file the context reaches and not 26 or 46, and they are what is left to take away if a measure on amenable says they matter.

## Update (2026-11-30): what the second perf record said, and what changed because of it

The record of 85a614f0 (cold 518.7 s, warm 42.9 s, incremental 332.9 s) was slower than the one before it (460.6, 38.7, 231.4). What it showed, and what was done:

| Found | Evidence | Done |
|---|---|---|
| The passes at each flip cost 31 s (cold) and 19.6 s (incremental) and spared nothing | leaf verification fell by 3.07 M memos and `leaf_read` went 34.0 s to 36.9 s; the restore pass spared 3.2 s for 3.4 s | no pass at a flip; the restore pass stays (`82857ead`) |
| The harvest read every function of every file in every context | in a crate of files no gate reaches, 31.8 memos walked for each file | a context reads only files its gates reach (`contexts/relevance.rs`, `f4c085ad`): 2.5 per file |
| Restore decode 28.7 s to 93 s for the same bytes and code | the real 1.1 GB state read cold in 70 s serial, 0.4 s cached | files read ahead (`16c2d817`), chunks compressed 8.7x (`daea1257`): cold 26 s serial, 14 s ahead |
| The pass examined every memo of the world | 761 memos for each file of a crate the flip cannot reach | the memos salsa's own durability check spares are left to it (`2413a75b`) |

Still open, in order of size: the executions of an incremental run that are not persisted (192 k macro expansions and 191 k id maps, 39 k bodies, 51 k inference results: the record's `segment_executed.*`), most of which came from the harvest and its aftermath and are to be read again; decode CPU of `direct_facts` and `resolved` (6 KB an entry, 140 us); one file a segment for restore (4.5 k files, 3 ms of seek each cold).

Read in the next record: `semantic.contexts.skipped_files` and `skipped_functions`, `semantic.relevance.{considered_files,held_files,everything,names}`, `segment.projection_contexts_context_harvest.verified_memos`, `segment_executed.projection_contexts_*` and `projection_finish_flips_*` against 243 k and 106 k, `cache.prefetch_micros`, `cache.<segment>.{file_wait_micros,edges}` per segment, and `cache.chunks.{chunk_bytes_stored,micros_compressing}`, and `semantic.contexts.restore.*` for the one pass that is left.

### Later the same day: what one reference could rerun

The record had said where time went; the real saved state said why two segments were big. A `resolved` or `direct_facts` memo kept about 1,100 edges of its own: three persisted queries for each of the 359 crates its file is in (cordial's package is one source root of 360 crates, a test target for each test). Decode is 130 ns an edge, so those two segments were 36 million edges of the 29 s. Three readers asked every crate where the first would do (the module of a file, the edition, the crate a description names), and `module_path_of` did the same for `file_items` (83 KB values, 1,116 edges a memo). Held by `tests/file_in_many_crates.rs` (the saved edges of a memo do not grow with how many crates include the file, for `resolved`, `direct_facts` and `file_items`; and the lookup in a crate's own root file reads one crate), each with the old scan back making it fail.

The larger hazard found by asking what else reads a wide list: every one of those lookups depended on the value of `source_root_crates(root)`, the list of all 360 crates. Adding one test file adds a crate, and `tests/new_crate_reuse.rs` showed a restored run after it running 921 persisted queries for 24 files where a run that changed nothing ran 26: the facts of every function of the package. The readers now ask per-file persisted queries (`crate_rooted_at_file`, `file_shares_root`, `root_has_crate`, `first_crate_with_file`) whose answers stay equal when a crate is appended; the run after adding a target runs what is made of a function as often as the run that changed nothing. About 25 cheap per-file answers are asked again once, which is where the change stops.

Probed and held by a test: an edit to one file (`edit_reuse`, `restore_scaling`), a flip (`flip_scaling`, `flip_relevance`), a test target added (`new_crate_reuse`), a file in many crates (`file_in_many_crates`). Not probed: a dependency added or removed in Cargo.toml, a file renamed or moved, a feature changed in Cargo.toml, a package added to the workspace. Each is a fixture of this shape (restore, change, count what ran of the heavy queries against a run that changed nothing).

### The check that the skip dropped nothing

A run that reads fewer files is only better if it says the same. Both records so far agree on what the contexts found: `semantic.contexts.kept` (functions whose facts a context changes) is 656 in the cold run and 68 in the incremental one, and `semantic.contexts.new_here` (functions only a context has) is 587 and 3; `semantic.contexts.functions` is 3,982 and 3,998 cold (16 more with the code added between the records). The next record must have `kept` and `new_here` equal to these (and `functions` within the code added since). A `kept` below 656 is a function the skip did not read that a context changes: the first thing to look at, with `semantic.relevance.*` and `semantic.contexts.skipped_*`.

### The third record (81e13840): cold 456.2 s, warm 29.3 s, incremental 197.2 s

| State | fa64e972 | 85a614f0 | 81e13840 |
|---|---|---|---|
| cold | 460.6 | 518.7 | 456.2 |
| warm | 38.7 | 42.9 | 29.3 |
| incremental | 231.4 | 332.9 | 197.2 |

What the record showed:
- **Restore**: decode 93.0 s to 8.9 s, edges expanded 39.3 M to 6.3 M, `direct_facts` 9.5 s to 1.9 s, load 133.9 s to 38.6 s (the files were cached, so waits were near zero; the prefetch ran concurrently, 8.9 s). The 1,100 edges a memo and the buffered, compressed reads did it.
- **Save**: cold bytes written 1.04 GB to 732 MB raw and 114 MB stored; save 46.2 s to 28.2 s.
- **Soundness oracle held**: `kept` 656 / 68 and `new_here` 587 / 3, as in the earlier records.
- **The skip of files a context cannot change did not fire** (`skipped_files` 0 in both runs): `semantic.relevance.everything` was 1 in every context, because any `cfg_attr` on an atom of a context read everything, and cordial has dozens (serde derives, `tracing::instrument`, kani's `Arbitrary`), and a gated module defined every name inside it (1,895 names, the commonest in every file). Fixed (`a101ce9d`): a `cfg_attr` reads everything only for a derive or attribute macro that is not known; a gated module is its own name.
- **A cost I added**: `crate_modules_in_file` ran 251,553 times in the incremental run (303,399 cold): the first crate that has a file was found by asking each crate of its source root, 51,815 (crate, file) pairs for 2,772 files, about 19 each, each run again by every flip. Fixed (`c7d76f29`): a table of which crates have which files, one persisted query, and the crate nearest the file first when several have it.
- **Not ours, and fixed anyway**: `setup_crate_targets` was 2.2 s then 16.8 s: it is `cargo metadata`, which a run asked about twenty times (six in one `open` of a one-file project), 6.1 s each for cordial and 1.0 s with `--offline`. One kept, offline-first answer for each kind of question (`ed972d7f`). The record has no number for how many calls a run makes; the next one's `setup_crate_targets` and the phases that were 6 s heavier than they look will say.

Still open, by size: cold `evidence/prime_described` 129 s and `load/workspace_into_database` 70.7 s (no children; the next record needs them split before they can be worked on), the 2.9 M executions of a cold run (233 k macro expansions, 234 k id maps, 229 k macro args), cold `analysing_ra_ap_hir_def` 21 s to 46 s (unexplained), contexts 50 s and leaves 34 s and inventories 35 s in the incremental run, which the skip not firing explains in part.

### What a change to the manifest, a file or the workspace runs again (`tests/change_classes.rs`)

A package of 24 files and 48 functions, saved, then changed; what is made of a function (`direct_facts`, `resolved`, `function_evidence`, `persisted_evidence`, `fn_sig_for_fn`, `trait_environment_query`, `FunctionSignature::of_`) counted beside a run that changed nothing (7).

| Change | Before | After | What it was |
|---|---|---|---|
| an unused feature added | 155 | 7 | `extra_data` (features, name, version) rewritten, and `direct_facts` read the crate's display name through it |
| an unused dependency added | 254 | 14 (the new crate's own function) | `data` (dependencies) is one input that every read of a crate's edition, origin or root file depended on; `local_def_map` read as a whole; the lang crate found by walking dependencies; the trait solver read the dependency closure |
| a package added to the workspace | 62 | 14 (the new package's own function) | `file_at` read the whole set of local roots to order its probes |
| a file moved or renamed | not counted | 20 more, and the same at 12 and 36 files | its own functions, and what reads them |

The fix is the same each time: the thing read is a persisted query of one field or one name (`crate_edition`, `crate_origin`, `crate_root_file`, `crate_extra_attrs`, `crate_display_name`, `Crate::lang_crate`, `extern_prelude_lookup`, `file_at_path`, `crates_with_trait_impls`), so that what ran again to the same answer stops there. **A cut-off only exists at a persisted query**: a non-persisted tracked function that reads `data` makes every persisted memo above it depend on `data`. To find such a reader, `RUST_LOG=salsa::own_edges=debug` says, for a saved memo, which ingredients its own edges are (a `data` there is the reader), and `salsa::input_read=debug` (extend its field test from `cfg_options` to the field) says which query read it.

The expectations of `hir_def`'s incremental tests gained `crate_root_file`, `crate_edition`, `crate_extra_attrs` (the first run's new queries), and lost a `file_item_tree_query` that no longer runs when a crate's data is written. `cfg_atoms` expects no re-collection of impls by a flip that gates a function, and has a test that a flip gating an impl changes what is collected. The `hir_ty` unit tests do not compile in this fork (89 errors, `with_position`), so they were not run.

Not done: a dependency that has impls (any real one) still makes every body that reads the impls in scope run again, which is right in principle (the new crate's impls may apply) and could be keyed by trait; and the class of changes to `Cargo.lock` (a version bump of a dependency) was not probed.

### What an edit to one file runs again (`tests/incremental_scaling.rs`)

The perf workflow's incremental run adds a constant to `src/perf/spread.rs` and ran 1,665,136 queries (198,292 macro expansions, 18,832 `direct_facts`, 251,553 `crate_modules_in_file`) in 197 s. The fixture (a crate of 6, then 30, files of a macro, a derive and two functions each, plus a `kani` context; one constant added to one leaf file; what it ran beyond a run that changed nothing) showed what an edit costs for each file it has nothing to do with:

| Per file | Cause | Done |
|---|---|---|
| `generated_definition` 3, `StructSignature` 2, `AttrFlags::query_` 1, `places_in` 1 | `generated_in(krate)`, the index of what macros generated, is one non-persisted query over every definition of the crate (`declared_in`, then `site_of` and `describe` of each): any edit to the crate made it again. | `generated_in_file` (persisted, one file: its modules and the modules written inside them); a lookup asks the file's index first and the crate's only for what the file does not have; `generated_in_fingerprint` is made of the files' |
| the same, through `crate_functions` | one persisted query listing every function of the crate and finding each again from its description | `crate_functions_in_file`, `crate_functions` made of them |
| every function of every module a file declares, on an edit to the file that declares them (`lib.rs`, a `mod.rs`) | `ChildBySource` (what `sema.to_def` goes through) asks each module for its documentation's macro calls, read from the module's declaration in the parent file; `AttrFlags::docs` is not persisted, so each function's facts depended on the parent's text | `module_doc_macro_calls` (persisted, one module); `crate_supports_no_std` persisted too. Found by a temporary `salsa::fetch_edge` event (the parent query, the child query, in `function/fetch.rs`): reads only show the first computation, fetches show every dependency. The cut-off query still runs once for each module of the file's children (about 1 per module), and says the same. |

`tests/generated_per_file.rs` checks that the files' indexes say what the crate's does (derive, `macro_rules!` item, macro-made module, included file, inline module): `RUST_LOG=cordial::semantic::generated_check=debug` and `functions_check` say the same on a real run (`unsaid` is what a file does not say; a definition only the crate's index has is still found, by the fallback).

### The fifth record, and what the incremental run is made of (2026-11-30)

Cold 456 s to 392 s, warm 29 s to 9.6 s (the doc build below), incremental 197 s to about 177 to 207 s: the edit-scaling fixes did not move the real incremental run, because **what an incremental run spends is the 373 cfg contexts, whatever the edit**.

What the run record says now (`stale.<region> <memo> <- <changed>.memos` for what made memos out of date; `context_cost.<n context>.*` for each context):
- 323,673 memos were found stale in an incremental run before the extern-prelude fix and 181,799 after (`block_def_map ← crate_local_def_map` 95,000 and `extern_prelude_lookup` 48,000 were mine: the iteration of the prelude read the crate's whole map).
- Most of what is left is cheap and ends in the same answer (`function_in_scope ← module_declares` 28,900 is a set lookup; `first_crate_with_file ← module_file_owners` 15,900 is a binary search: the owner table is one memo that changes when a flip adds or drops a gated module's file, so the memo of every file reads it again, twice per flip).
- What costs is expensive queries that rerun for a flip: 24,000 body inferences, 190,000 macro expansions, 82,000 block maps. `inferenceresult_db_for_body ← TraitImpls::for_crate_and_deps` is 22,000 and `direct_facts ← ...` 7,500: **inference reads the whole impl set of the crate, so a context that gates an impl or a derive (serde, kani's `Arbitrary`) re-infers every body that does a method call.** Cutting it needs the impl lookups keyed by trait and by self type (`TraitImpls` is a map by trait; the lookup reads the map), as the module scopes are keyed by name. That is a change to hir_ty's method resolution and the trait solver's, and the next design decision.
- The skip of files a context cannot change reads 6 of 1,514 files in the incremental run (42 cold): the files the contexts hold are most of them.
- `semantic.contexts.analysed` is 373 per target in an incremental run: no context is reused. A context's result depends on the files it reaches and on nothing else, so one whose reached files did not change since the run that saved it could be taken from that run; the pass resumes from a saved list of contexts (`ContextsState`) but does not save what each produced.

**Unit-level, no run (`tests/cfg_atoms.rs`, 0.7 s): what a flip that gates one item infers again.** A table of 26 kinds of gated item (function, struct, enum, trait, module, constant, static, alias, macro, `use`, extern crate, inherent and trait and blanket impls of another type, a field, a variant, a trait method, an inherent method, a derive) over a crate of eight unrelated bodies: each infers again only what asks for what it adds, and none of the queries that make a body (`Body::with_source_map_`, signatures, predicates, scopes, the trait environment) run again for a body nothing reaches. It found, and the mutants prove the fix of, three coarse reads, each of a whole index where one answer is asked:
- the impl index of every crate the solver can see (`TraitImpls::for_crate_and_deps`, `InherentImpls::for_crate`), read by every body that makes a method call: now a persisted answer for each crate, trait and type (blanket impls for each crate and trait), and for each crate, type and method name (inherent);
- the set of traits in scope, computed eagerly for every body and walked by every method call: now lazy, and the traits of the module and the prelude that have an item of the name asked are one persisted answer of the module and the name;
- plus a soundness bug in the relevance skip that this surfaced (`context_flips`): the file of a module that a context's gate declares (`#[cfg(unix)] mod platform;`) was skipped as unreached, so its functions were counted active where the module is off.

What the per-context work was, found by a fixture that grows the package and counts what the contexts after the first two verify (`tests/incremental_scaling.rs`, `what_a_context_after_the_first_two_verifies_grows_by_no_more_than_a_memo_for_each_file_nothing_reaches`), and what was done about each:

| Per context, for every file or function of the package | Done |
|---|---|
| each function's activity list was read back from the graph, extended and written again (the sum grows with the square of the contexts) | gathered for the pass and written once (`contexts/activity.rs`) |
| each function's list of context facts, the same | the same |
| the observability inventory of the crate was read from the graph, merged and written whole | held for the pass, written once; the merge looks files up by place and not by search |
| the observability of every file was read, reached or not | only the files the context can change, and only once for each different set of what reaches a file |
| the gates of every file were read from memos and their names compared with the context's | read once into an index of what each atom reaches (`relevance::GateIndex`); a context is the union of its atoms' lists |
| the owner of each file and the cell of each module were found by memos that read a list of all of them, so a flip that turned a module off and on made them all run again | read by key, touched where the map says a module came or went (`first_crate_with_file`, `crate_module_cell`); the memos made out of date by a flip no longer grow with the files |
| a hash of every module of every crate (the audit of each flip) | asked for by debug logging only |
| every file a context reaches was read in every context that reaches it | a file's reading is kept by what of the context reaches it (`file_results.rs`), and given to the contexts that change the same of those atoms: cordial's `cfg_attr(not(kani), tracing::instrument)` makes `kani` reach nearly every file, and the hundreds of contexts that change `kani` the same way read each file once; `a_file_read_in_one_context_is_given_...` proves the answer is the same as reading in each, and fails when the key leaves out an atom that reaches the file |

What was measured before these (the last record, before the observability and gate changes): the contexts were 51.6 s of the incremental run, 21 s of it the observability of every file and 27 s the harvest, 26.5 s of which was the evidence of the functions of the files a context reaches. None of the changes above has been measured at the size of cordial.

What a measurement on amenable found (2026-11-30, `perf workflow --cold-only`, each row of the contexts kept apart in the run's metrics): the keyed lookups of the impls of a crate, as first written (a query for each crate, trait and type), made the cold run of cordial 10.1 million queries and not 2.8, and the cold run of amenable 471 s and not 244 s. They are now a keyed read recorded on the asking query, with the impls of a crate in one cell that says which keys changed: the cold run of amenable is 242.4 s, 2.25 million queries and 4.8 GB, as it was before. Amenable has one context for each of ten targets, so nothing there is given a reading by an earlier context (`files_given` 0): what the reuse does with hundreds of contexts has been shown on a fixture and not on a package. It has not been measured on cordial.

**Correction (2026-11-30).** `semantic.contexts.analysed` is the number of crates the contexts are about (`analysed_crates()`, `context_crates.rs`), and not the number of contexts: 373 for cordial, 111 for amenable. This file and the work behind it spoke of "373 contexts", and that was a misreading of the metric. The planner merges the requested contexts into as few compatible ones as it can (`merge.rs::group`), and a pass flips each merged context once: amenable's ten passes flipped one each (the rows have index 1 and `files_given` 0). What a pass costs is that one merged flip, which enables every feature at once: in amenable 559,000 queries executed, 33,000 memos made out of date and 427,000 verified, 44 s of a 242 s run; in cordial's incremental run about 66 s. The per-function writes that were gathered, the gates read once, the observability skipped, and the readings given to later contexts were aimed at hundreds of contexts a pass flips, which a run does not have. Whether a pass flips more than one merged context in cordial is in the rows of its next run. What would cut the cost is what the one merged flip makes run, not the reuse among contexts.

Not done: a reading kept across runs (a file's reading for a context is still made again in a run after an edit, once for each different set of what reaches it, by verifying its memos); the memos of a gated module's files still run again where a flip turns the module off and on (11 out of date and about 80 verified per file of the module, in `gated_module_toggling`, a fixture that was not kept because it has no bound to hold yet).

Fixed this pass, each with a test that fails without it: the `cargo doc` of `cordial` itself rebuilt in every warm run (`build.rs` watched `vendor` as a whole and a scan of the documentation of a vendored crate writes in that crate's `target`: 28 s; the fingerprint of the engine hashed those files too, so a base state made under the old fingerprint is made again once); the folders load waited 27.7 s once for the disk (the same files took 0.13 s the next run) and is read ahead now by 16 threads; the relevance skip counted `#![cfg_attr(feature = "in-rust-tree", feature(rustc_private))]` as an attribute that adds calls.

Not done, in the order I would take them: (1) impl lookups keyed by trait and by type; (2) a context's result kept from the run before when none of the files it reaches changed (needs the per-context relevance, which is computed for the union of the atoms now, and what a context harvested saved by file); (3) the owner table in shards that a flip changes few of; (4) the cold load of the folders (54 s, the paths are not known before the first run; the library files never change and need not be read before something asks for them); (5) the evidence of derive-generated functions (39,684 of 60,207 primed, 47% of the worker CPU), which is Erik's decision.

### Derived functions

A struct with eight derives has seven methods written nowhere, and `functions_in` counts them: cordial primes 60,009 functions for about 10,800 written `fn` items. `prime.workspace_kinds.{written,generated}` and `{written,generated}_micros` in the next record say how many and what each kind cost. If the generated are most of the 129 s, what is asked of them (the evidence of a body that is a template) is the question, and it is Erik's to decide whether the call graph needs them.

## What to read in the next record, by change

| Change | Read | Compare with |
|---|---|---|
| Chunk size (1024) | `cache.chunks.{chunks_written,chunks_linked,chunks_taken,chunk_bytes_*,micros_*}`, `segment.projection_save_write` | cold 57,435 files and 90.7 s; incremental 14.4 s |
| Scaffolding only under pressure, least needed first | `segment_executed.<region> <query>.executions` for `parse_macro_expansion`, `ast_id_map`, `macro_arg`; `executed.*.executions`; `eviction.dropped_scaffolding`; peaks in `phase_queries.*.peak_kib` (memory is the price) | 474k dropped, about 492k rebuilt; contexts 61k/61k/25k, inventories 110k/110k/44k |
| Restored sets checked by verdict | `phase_queries.*.set_members` and `set_checks` | 97.5 M members, 653k checks in the load |
| Local file text `MEDIUM` | `segment.*.verified_{low,medium,high}`, `segment_verified.<region> <query>.{memos,edges}` | 141 M edges verified, leaves 76.7 M |
| Certification | `semantic.contexts.<flip|ordinary_back|restore>.{certified_memos,certify_left_memos,certify_edges,certify_micros}`, `certify_left.<step> <query: blocker>.memos`, `segment.*certify*`, and the verified numbers above | the leaves and harvest verified 73.7 M and 6.4 M edges, 614k memos a flip |
| Doc toolchain | `cache.units_fresh`, `cache.units_built`, `cache.cargo_doc_micros`, `cache.waited_ms` | warm 29.2 s |
| Save loss | `persistence.*.{clean_memos,not_clean_in_memory,not_clean_other,planned_chunks,reused_chunks}` | 9,423 of 59,900 chunks taken |
| Where the rest is | `semantic.contexts.{parse,to_def,evidence,compare,graph,calls}_micros`, `semantic.leaves.{definitions,prime,facts}_micros`, `load/*`, `setup/*`, `evidence/*`, `target/*` | unsplit regions |

## Update (2026-11-29, night): a flip no longer re-verifies the whole world (certification)

**The problem, in one number.** After a flip, verification walked every memo that read any cfg, which is the function layer of the whole workspace:
`tests/flip_scaling.rs` measures a workspace of N files that hold nothing a flipped atom reaches, and a flip verified **57 memos more for each file**
(28 per function). In the incremental run that was 0.4 to 0.6 M memos per flip. It is **0 more for each file now**.

**What was done, in two parts.**

1. `salsa::Database::certify_unchanged_memos` (`vendor/salsa/src/certify.rs`, additive, off unless called). It applies the rule of verification to every memo at
   once, from the bottom, and runs no query: a memo is shown valid when every input it read last changed no later than it was verified and every query it read is shown
   valid in turn. It marks the memo verified as a shallow verification does (outputs validated). It reads the same records verification reads
   (`field_changed_at`, a query's `changed_at`, the watermark, an interned value's own `maybe_changed_after`); a dependency of another kind is left to verification, so it
   can only do what verification would have done. Restored sets are checked once each. It is a no-op with the `accumulator` feature on.
2. `FlipSession::flip_context` makes the definition maps of the flipped crates (the harvest's first reads would) and then certifies; `finish_flips` certifies again once
   the ordinary cfg is back and the maps are settled. `cordial::certify_flips(false)` turns it off. The order matters: certified before the maps, the pass leaves everything
   downstream of `module_declares`, `external_def_map` and `crate_module_cells` (the report's `left_for` says so); after them it leaves only what the gated code really changes.

**Why it is sound, and how that is shown.** `tests/salsa_certify.rs` is a differential test: a subject certified at random points and an oracle that never is get the same random
program (inputs, queries, tracked fields made by a query, keyed entries touched and read, interned values that expire, persisted and transient queries, a durable input, save and
restore with verification before the save) and the same random operations. At every read: same answer, the same queries run, and the subject verifies no more. A failure
prints its seed and the shrunk replay. It was checked by mutation: the harness fails for each unsound variant tried (field changes ignored, a query's change ignored, an interned
slot's reuse ignored, sets ignored, the watermark ignored, everything certified). Not covered: validating a certified memo's outputs, which is copied from
`update_shallow` and cannot be seen in the harness. `tests/flip_certification.rs` does the same on cordial itself (gated items, a macro, a derive; cold, restored, restored after an
edit; certified or not): the same analysis, and it also fails for the unsound variant.

**Also certified: the restore.** `prime_function_evidence` certifies once the definition maps are made in a restored run (`tests/restore_scaling.rs`: after one file is edited a
restored run verified 43 memos more for each unrelated file, and none now). It is behind the same switch, so `flip_certification` covers it.

**Settled on the way, with no change to make.** (a) `salsa_stale_ids`: the takeover test fails without the generation guard (the free-slot test passes either way, as it should).
(b) Output validation by a certified memo is `specify` only (neither cordial nor the vendored rust-analyzer uses it, and tracked structs are not validated outputs in this
salsa), copied from the shallow path. (c) The save: `tests/restore_save.rs` shows a chunk is lost only for a memo in it that changed, so the 84% re-encoded in the real run is
volume, changed memos times chunk size (about 1,000 entries now, 64 before): read `persistence.*.not_clean_in_memory` in the record, and if it is large, make the chunks of
volatile ingredients smaller. (d) `direct_facts` flattens 6 s at 90% of its chunks reused because every save rebuilds the set table (restore 1.4 s, localize 1.5 s) that the
reused chunks' set numbers refer to: keeping the old table and appending new sets would spare it, and is a change of numbering, not started.

**What to know.**

- The pass costs about 1.2 µs a memo (`a_pass_over_many_memos_costs_little_for_each`, which bounds it at 2 µs): about 1.2 s for a million memos, twice a flip. It was 1.6 µs
  before the interned scan took no locks (a scan with exclusive access does not mark values interned: `certify::scanning_exclusively`). Most of the rest is looking for memos across
  struct types that several queries share; a slot-major scan would cut it.
- The definition maps are now made at the flip and not at the first read. They would be made anyway, but the region is `certify/maps` in the record.
- Memos nested deeper than 4,000 queries are left to verification (`too_deep` in the report).
- A saved state saved out of date, restored, loses what backdating a transient query gave it: verify before the save, as cordial does (the harness does).
- Not measured on cordial itself: the effect on the contexts, inventories and leaves. The record will say (`segment.*certify*`, `semantic.contexts.certified_memos`,
  `certify_left_for`, and `segment_verified.*` per kind).

## Update (2026-11-29, evening): where the time goes on cordial itself, what was found, and what is left

The recipe (`cordial perf workflow cordial`, records `1795941254-fa64e972-workflow-cordial-*`) gave cold 460.6 s, warm 38.7 s and
incremental (a `pub const` added) 231.4 s. The cost does not depend on what changed, which is the finding that matters: the contexts
phase is 148 s cold and 135 s incremental, and the save, the load and the contexts do work in proportion to the whole workspace.

**Found, with the evidence in the record, and fixed (each has a test that was red first, unless noted):**

- *Chunks of the saved state* (77eb6303). A cold save wrote 57,435 chunk files in 90 s (1.6 ms each). `crate_modules_in_file`
  (511,506 entries of 50 bytes, 21 s) and `keyed` (662,553, 17.7 s) were chunks of 3 KB, one file each, and flattening their
  dependencies was 0.17 s of the 24 s. `KEY_MODULUS` 64 to 1024. The chunk event now says hashing, probing, linking, writing and
  reusing (`cache.chunks.micros_*`). The saving this buys is not measured.
- *Scaffolding let go of at a share of the budget* (55d47cc8, bce35b7d, 749841a7). The default dropped trees, expansions, id maps and macro
  arguments at 30% of the budget (6.2 GB of 20.9 GB), which cordial always holds: 473,980 values dropped in an incremental run, and the
  contexts, inventories and leaves stages executed about 492,000 of those three kinds of query again (`segment.*.top`). Now they go only
  under pressure, one kind at a time, the least needed again first (`EvictionDemand`, kept in `eviction_demand.json` beside the metrics so the
  next run's first pressure has history), and it stops when the pressure is relieved. `--memory-parsimony` and `memory_parsimony` are gone.
- *Overlapping restored sets* (7ee42490). The incremental load checked 97.5 M members of 653k set checks, from a universe of 374,060 edges:
  each distinct set walked every member again. A verdict per edge for the revision, in a table by position in the ingredient's list.
  `salsa_overlapping_sets`: 60 sets of 161 edges, 19,440 member checks to 1,740.
- *`cargo doc` of the warm run* (8edbbbfc). The warm run waited 29,232 ms for it (`cache.waited_ms`); in the other states it was hidden
  behind minutes of analysis. Fresh, it takes 0.26 s. Running it through rustup's `cargo` and then the toolchain's own (or the reverse)
  rebuilt nine units (40 s) each time, because `RUSTUP_TOOLCHAIN` being set or not is part of what cargo remembers: the scan now names the
  toolchain itself. **Not shown to be what the warm run waited for**: the recipe's three runs share one environment. The record now says
  `cache.units_fresh` and `cache.units_built`.
- *Not a cause* (`salsa_chunked_functions`): reading a restored memo does not spoil its chunk. Nine chunks of ten were markers with every
  memo read and one run again.

**Measure added, not yet read in a record:** the evidence region (124 s cold, one region) is now `definition_maps`, `find_functions`,
`prime_described` and `prime_enumerated`; the setup (14.3 s cold) is `setup/etiquettes` and `setup/crate_targets`.

**Open, in the order the numbers put them:**

1. *Every flip is a revision, and every revision re-verifies what the stage reads.* The incremental projection verified 141 M edges:
   leaves 76.7 M (73.7 M in `leaf_read`), evidence 34 M, inventories 18.4 M, contexts 7.5 M. 348 flips (`new_revision=348`) each write the
   local crates' `cfg_options` at `Durability::LOW` (`flip.rs`, `write_cfg`), so each stage that reads after one walks about 212k edges again
   (73.7 M / 348). The restored sets now cost little to check; the memos made in this process have their edges in lists, not sets, and each
   is walked per revision. An idea, not tried: verify by what changed (the few inputs written in the revision) against what a memo reaches,
   and not by walking what it reads.
2. The contexts phase executed 1.37 M queries restored, against 0.76 M for the whole cold contexts phase. The scaffolding rebuilds are most of
   it; what is left is not split.
3. Cold: the evidence region (now split), the 14.3 s setup (now split), `analysing ra_ap_hir_def` 26 s, and the save, which has not been
   measured since the chunks changed.
4. `direct_facts` is flattened at 6 s incremental even though 90% of its chunks are reused: 1.4 s restoring sets and 1.46 s localizing.

**Do not run the recipe again until the list above is worked through** (Erik, 2026-11-29): demonstrate each in a test first.

## Update (2026-11-29, later): a restored run on cordial itself crashed in the leaves stage, and why

`cordial open` on this repository, restored from the state a **completed** run saved and given an edit that changes tokens
(a comment changes none, so the stored results are served and nothing is analysed), panicked in a `cordial-prime` worker:
`salsa::dead_read`, `ModuleCellLt`, state `Deleted`, query `trait_impls_for_crate`. It happened on every such run (four times), and
not on a run restored from the early save (which is why a run that crashed made the next one pass). The workflow record showed
it only as an incremental state with 0 stages.

**Cause** (read from `salsa::discard`, `salsa::slot` and `cordial::keyed` events, with a diagnostic that said whose map held the
cell: `ra_ap_hir_def`'s, for a block module, deleted by `cordial`'s map). Two places in `tracked_struct.rs` took an id from a memo
or from the saved state and used the **slot**, not the id's generation:

- `update` (a query making a struct again) updated whatever was in the slot if it was not deleted, so an id a restored memo
  listed (generation 0) took over a live struct of another query that had been made in the slot after it was freed
  (generation 1). 766 such takeovers in one run, all `ModuleCellLt`: the flips free `cordial`'s cells, and the block maps of
  `hir_def` made in the leaves stage take the slots.
- `delete_entity` (a query no longer making a struct) deleted the slot's occupant for an id of an earlier generation, which is how
  the struct the block map held ended up deleted by `cordial`'s map.

Both now treat an id whose generation is not the slot's as a struct that is gone: a new one is made, and nothing is deleted. Test:
`salsa_stale_ids` (the slot reused by another query's struct against a slot nobody took). With the change, a run restored from the
state that crashed completes (exit 0), with 766 takeovers refused and no dead read. The deferral of `757f6134` (a struct read in
the revision is deleted in a later one) is a different guard and stays.

**What the workflow recipe lacked** (it was removed from `cordial.toml`): the log filter, a record that fails on a non-zero exit or
an `ERROR` event instead of saving an incremental state with 0 stages, a correctness check against a cold run, and phase timings
that add up to the wall time. A cold run on cordial was 539 s, 510 s of it `source_ir`, and the record cannot split that; read
the phases from the log (`cordial::phase_queries`, `cordial::segment`, `cordial::hook_timing`) until the recipe does.

## Update (2026-11-29): 220 s to 60 s, what was fixed since, and what the logs say is left

Same measurement (amenable, a comment appended to one file, restored run). Wall **60 s**; the phases of the run: setup 0.4 s, restore 10 s (decode 5.4 to 5.9 s), load and first maps 3.5 s,
projection 41 s, the per-crate tail 4 to 7 s.

| projection phase | s | notes |
| --- | --- | --- |
| evidence | 2.2 | 127 derive-generated functions of `amenable_time` do not round-trip through their description, so that one crate is enumerated |
| ordinary + inventories | 2 | the ordinary build's own work is asked before the save, and a restored run does not execute it |
| save | 5.3 | verify 1.1, write 4.2: encode 2.6 s of which `direct_facts` 1.8 s, flatten 2.1 s of which `direct_facts` 1.76 s |
| contexts | 18.8 | flipped definition maps and the macro expansion under them |
| leaves | 7.8 | |
| finish flips | 3.5 | |

**Fixed this session, with the run that showed each** (all committed, targeted tests green):

1. *Source roots read as a whole* (9950de54, ffedb708). A dependency's generated `private.rs` changing build directory (`serde-bbbf…/out` to `serde-045d…/out`) rewrote one library root, and
   every description lookup that had read any root (20.5k `resolved` memos) ran again. `file_in_root` and `path_in_root` (`ra_ap_base_db/src/root_lookups.rs`) ask a root one path or one file
   at a time, so a lookup depends on its own answer. 20,505 stale `resolved` became 60; evidence 5.2 s to 2.3 s. `file_at` asks the workspace's own roots first, so a library root is not
   given a key for each path (the first version interned 60,962 keys, 13 MB, and cost 0.7 s of restore).
2. *Proc macro expansions kept in the saved state* (9dd77a03, `ra_ap_hir_expand/src/expansions.rs`). The cache was per process and empty at the start of every run. It is now a part of the saved
   state (`expansions`), written at the save and again when the projection ends (the flips come after the save), and an entry is taken only for an input that is equal in the expander's
   identity (dylib path, stamp, kind, name: the build of the dylib), the calling crate's environment and working directory, the tokens and the three site spans. Entries nothing asked for in
   a run are dropped at its save. Server expansions in an edit run: 9,524 (8.05 s) to 4,598 (3.74 s). Lookups cost nothing (13.7k in 0.03 s); only misses do (0.85 ms each).
   `tests/proc_macro_expansions.rs` proves each guard can fail (dylib, environment, directory, tokens, spans).
3. *`Present::of_key` looked in the file to see the function is written* (ea4611d1). A description that has just found a function has found it in the files as they are, so the check was
   parsing the expansion of every macro that made a function, in every process (41 queries a run in `saved_generated`'s unchanged restored run, limit 40).

**What the remaining 4,598 proc macro misses are** (`cordial::proc_macro::miss=debug` says it, per miss): 2,880 have the same tokens and other site spans, 1,053 the same site spans and
other tokens, 665 both seen separately, none a new input. The spans carry syntax contexts made from `MacroCallId`s that the flips create after the save; they are not saved, so an edit that
interns any new id shifts their numbers. Taking those entries needs the cached output's site spans rewritten to the new ones, which is sound only if every span of the output with an old
site's context is exactly one of the three site spans (a joined span keeps the context and not the range) and no input token equals a site span; otherwise it is a miss. About 2 to 3 s;
not done.

**The other categories of reuse** (the list from the 2026-11-28 discussion):

- *Per-memo lazy decode.* Not started. The restore is 116 segments (357 MB, 7 M edges) with no large term: `MacroCallId` 0.9 s, `direct_facts` 1.25 s, `resolved` 1.1 s, `SyntaxContextImpl` 0.5 to 1.0 s, `expand_pure_macro_of` 0.4 s. It wants a profile inside the decode before a design.
- *Flatten at save.* `direct_facts`: 20,552 memos, 20,534 clean, 19,932 reused from linked chunks, yet 137k sets are restored (0.47 s) and localized (0.48 s) to keep the set ids the linked chunks name. Skipping
  them means keeping the universe's ids across saves without decoding it. About 1 s; a change to the vendored salsa.
- *A base for registry dependencies.* Not started. It helps a first run, and the tests have no dependencies; amenable has 128 library crates.
- *The results store key.* Does not apply: `results_digest` is for a run in processes, where any source edit should change it. The incremental path is the saved state and the per-crate IR key.
- *Cached first state of a fixture.* Not done: a first run is part of what most of those tests assert, and a state cached by fixture text would stop them proving the cold run.
- *Tests on the shared base.* `cordial::testing::state_with_base` is used by 12 `saved_contexts` tests (50 to 110 s down to 11 to 32 s), `restored_derive_evidence`, `saved_generated`, `saved_proc_macros`,
  `macro_expansions`, `one_parse`, `context_parses`, `module_discovery`, `memory_pressure` and the `context_flips` tests that save and restore. A test that asserted `!restored` on its
  first run asserts that the state directory does not exist instead (a run restored from the base is restored). Left cold on purpose: the slow-tier measurements of cold behaviour
  (`cfg(not(feature = "quick"))` in `saved_contexts`), `saved_state`, `base_state`, `segments`, `saved_state_allocation` (they are about the cold run or the saved state itself). `edit_reuse`'s four quick tests are routed (the two that compare
  a run restored after an edit with a run from nothing are cold on purpose). `verify_before_save` stays cold: a run that starts from the base verifies 135 persisted memos before its
  first save (`file_in_root` 9, `path_in_root` 1 and others) that the base holds about its own tiny build project, whose source roots the workspace replaces, and a test of "nothing to run
  again" cannot start from them. That is also a cost of every first run from the base, small; the base's project could be left out of what it saves. Not yet routed: the slow-tier
  `context_flips` tests, whose first-run assertions have not been read.
- A failing `saved_generated` count now says which queries ran and what made them run again (`tests/support/stale_causes.rs`).

**Log filter for the next look**: `RUST_LOG='warn,cordial=info,cordial::cache=debug,cordial::proc_macro=debug,salsa::stale=debug,salsa::persistence=debug,salsa::execution=info'`. Add
`cordial::proc_macro::miss=debug` for why a lookup missed (it compares each miss with every entry: slow). `salsa::persistence=debug` gives one flatten event per ingredient
(`micros_restored_sets`, `micros_flattening_memos`, `micros_localizing`) and `salsa::state_size=debug` the encode time of each ingredient. Keep the log of a run you compare against: the
comparisons in this section that could not be made were of runs whose logs had been deleted.

## Update (2026-11-28): where an incremental run on amenable spent its time, and what was fixed

Measured on amenable with a comment appended to one file (restored run, canonical saved state). The fixes and the findings, with the run that showed each.

**Before** (380 s wall): restore 11 s; the edit itself 7 s (4,868 functions evaluated of 20,545); the ordinary pass and its contexts about 60 s; save about 20 s;
**140 s in which no query ran and nothing was logged**; then 141 s of nine per-crate passes (each re-flips the contexts of its crate), in which 259 of 329 s of query
self-time was queries that ran *again*, 98 % of `for_body_` and 99.5 % of `direct_facts` reruns coming out equal (`salsa::backdate` verdict "the value is equal").

**After** (220 s wall, the same edit): `source_facts` 141 s to 1.2 s; `direct_facts` reruns 77k to 33k; `for_body_` reruns 77k to 47k.

1. **The 140 s was `cargo run -p amenable -- dump-registry`** (`fetch_contract_records`, the unnamed-contract-bound rule), run on every run: after any source edit it is a full
   build of amenable with all features. Its span had no event, so a run showed nothing. A dump is now reused when it was built with the current features from sources that say
   what they say now: none newer than it, or the newer ones have the same significant tokens (whitespace and plain comments left out, documentation kept), by a digest recorded
   beside the dump (`6febf54d`; `tests/registry_dump_freshness.rs`, `Edit::{SomethingToCatch, DocumentationToCatch, NothingToSee}`). The build and the reuse are events on
   `cordial::cache` (`elapsed_ms`). The dump holds names, fragments and indices, no lines, so a token digest is sound.
2. **`impl_to_def`, `trait_to_def` and `enum_to_def` read the whole module** (`94142d85`; `tests/restored_gated_declaration.rs`, red 3 against 1, green 1 against 1). Analysing a
   macro call in an impl method maps the impl node to its id through `dyn_map`, the map of everything the module declares: a declaration only one context has staled every
   method of every impl in the module. `fn_to_def` already used `declared_function` (an id made of where the item is written plus the persisted `*_in_scope` query, whose
   answer backdates); the others now use `declared_impl`, `declared_trait`, `declared_enum`. `direct_facts` stale on a module's `data`: 55k to 424. **Not done:** struct, union,
   const, static, type alias have no `*_in_scope` query; add them (the same shape) if `cordial::whole_module` shows `source_to_def.rs` `ModuleId` reads again.
3. **Names for ids**: a stale event's `changed_key` was a bare id. `cordial::keyed` (debug) says what every touched key and every module cell is (`2fbcf5f7`), to be joined by id
   (`key=` and `cell=`), which named the top `keyed` cause on amenable: the scope key of the name `Evidence` in `amenable_core` (it resolves differently in a context, so what
   uses it is inferred again there, which is the context's own work and not waste).

**Per-crate reuse (9c730342), am18: 220 s -> 100 s wall.** The run cache had one key over every file of every package and pruned other entries on write, so a comment in `amenable` (which nothing depends on) re-analysed all nine other crates: 124 s of 220. The IR of a crate is now kept in `cache/run-crates/<crate>-<digest>.ir.zst`, the digest covering every input that is not a Rust source of a package plus the sources of the crate's own package and of the local packages it depends on (any kind, transitively). Manifests, lock files and any non-`.rs` file still count for every crate. am18: nine crates "reused from the run cache", `amenable` alone analysed. Assumption: the IR of a crate reads nothing of its dependents (the workspace call graph and path inclusions are separate, keyed globally). Tests: `run_cache_crate_keys` (red before: an unrelated edit changed the key), `result_cache::an_edit_of_a_crate_leaves_the_cached_analysis_of_one_that_cannot_see_it`. An edit to a crate with dependents still re-analyses it and them; the impl-table finer reads below are the lever for that case.

**Where the 107 s went (am20, after per-crate reuse, window off).** Restore 10.5 s (8.6 s decode, 5.3 s of it the module cells, now lazy); load and evidence 8 s; contexts 19.8 s; leaves 12 s; `finish_flips` settle 13.1 s; save 26.9 s (14.1 s verifying persisted memos, 12.5 s encoding, 9.4 s of that flattening, 6.5 s for `direct_facts`); tail about 10 s (`antipattern-inventory` 4.1 s, now a shared index). `cargo doc` never waits (0 ms), the call graph is 29 ms.

**The real problem, measured: the flip round trip.** 13,111 of the 13.4k `direct_facts` reruns (14.6 s), and the matching `Body::with_source_map_`, `generated_definition` and macro-parse reruns, happen **after** settle, in the verification before the save, not in the contexts (about 370) or leaves (about 560). Cause: a shared query (the trait tables, `cfg_atom_enabled`, expansions) is recomputed under the flipped cfg, overwriting its memo, and again under the ordinary cfg, compared with the flipped value and so stamped "changed" twice. Readers that never ran in the flip then re-execute to find nothing changed. The old value is gone when the flipped one overwrites it, so nothing can restore the stamp. These reruns also make the memos dirty, which is why `direct_facts` flattening (6.5 s) and verification (14 s) are so large.

**Attempted and dropped: keep the replaced memos for the window and swap them back** (patch kept outside the repo at the time; the idea is in this paragraph). Salsa kept the first memo each query replaced while the flips were open and put them back after. It needed three fixes to be sound (forget before put-back, since the forget decides what depends on a change by its stamps; drop the value of struct-making memos touched in the window so they run again; keep non-LRU non-persisted originals too), and on a five-function fixture it made no difference (5 reruns after the flips with it off, 6 with it on). On the real tests it **broke four of `context_flips`** with salsa panics (`interned.rs:1301`, `tracked_struct.rs:908`, `attrs.rs:396`): a restored original can hold ids (tracked structs, interned values) that the window deleted, and nothing checks the ids inside a value. A sound version has to restore only memos whose values hold no ids that can die, or re-verify the ids, and the gain is unproven. Do not retry it without a way to check the ids and an amenable measurement first.

**Measured on amenable after the lazy module cells and the shared contract index (am21): 104 s.** Module-cell decode 5.3 s to 0.28 s and `antipattern-inventory` 4.1 s to 0.06 s, as intended, but the run is no faster (107 to 104 s) because the other restore segments came out about 4 s slower in the same run and the 77 s amenable pass is untouched: it is the flips and the save.

**The best lead: save the state before the flips (am22, 53 s, but it crashes).** The saved state never holds what the flips make (it is forgotten when they end), so saving the verified ordinary state right after the ordinary pass writes the same state without the disturbance the flips cause. Moving `save_state()` to just before `project_after_ordinary` in `projection.rs` took the save from 26 s to 4.2 s (verify 13.8 s to 1.1 s, encode 12.5 s to 3.0 s) and the amenable pass from 77 s to 31 s, with 294 `direct_facts` reruns instead of about 13,000. **That run was not valid:** it panicked in the leaves stage, `tracked_struct.rs:908: cannot delete read-locked id`, in `crate_local_def_map` while re-making a library crate's map (`gone=184` modules) in the first `+test` flip, after the contexts stage had passed. The save's reads (fingerprints, parallel verification, the state's encoding) run before the flips and the failure is order-dependent: a module cell read in a revision cannot be deleted in it. Two small fixtures (`context_flips`) pass with the early save, so a repro needs the leaves stage with a library crate whose map the flip re-makes. Next: reproduce it in a fixture, then either re-make the maps in dependency order after each flip write (as `build_definition_maps` does at the start) or find which read leaves the lock. A sound early save is worth about 50 s of the 104.

**Early save, made sound, and the proc-macro cache: 104 s to 73 s (am23, am24), same reports.** The crash above was a rule of salsa, not of the save: a tracked struct read in a revision cannot be deleted in it, and two maps of crates that depend on each other (`amenable_core` and `amenable_derive`, which the log warns are cyclic) read each other's modules, so whichever is made second deletes what the first read. The deletion is now left for a later revision (`salsa::deferred`, 4 times in the run); `tests/salsa_deferred_deletion.rs` is the repro in 5 ms and is red without it. With the save before the flips: save 26 s to 6.6 s, the amenable pass 77 s to 58 s, `direct_facts` reruns about 13,000 to 647 (am23, 78 s). The cost: the inventories and leaf evidence that run after the ordinary pass are no longer in the saved state and are made again by the next run (`restored_module_data` now allows a comment to decode up to half the modules). Then the proc-macro expansion cache (am24, 73 s): 4,184 expansions found by whole-input equality, settle 12.0 s to 7.3 s.

**What the 51 s that is left is made of (am24).** Contexts 18.8 s: query self-time 17.3 s over 210,681 executions, so it is executions and not overhead: the definition maps of the 24 flipped crates are made again (macro expansion parsing 21k, `ast_id_map` 21k, `macro_arg` 15k, `expand_pure_macro_of` 8.6k, `crate_local_def_map` 2.6 s). Leaves 11.5 s and settle 7.3 s are the same shape. The flip writes the context's cfg into all 24 crates, so all 24 maps are made again for each of the four flips. A crate whose files and dependencies mention none of the atoms that differ could keep its map, but the atoms are `test`, `kani`, `verus`, `creusot` and features, which a library crate's sources mention nearly always, and a macro from a dependency can emit a gate the user's source does not show, so a text scan is not enough to prove a crate unaffected. The safe form is per module (`shared_modules` already takes unchanged modules from the earlier map) and needs the map made again to cost in proportion to what changed, which it does not: `taken_from_original=7` of 250 modules in the largest rebuild.

**What the plan's other items turned out to be.**
 Restored memos are already lazy (their values stay as bytes until read), so decoding them eagerly was never the cost; what is left of the 8.6 s restore after the module cells is re-interning (`ItemKey`, `MacroCallId`, `SyntaxContext`, about 3 s). A proc-macro expansion cache saves only the repeats across the contexts (about 4 s of the 12.5 s), not all of it.

**Tests start from the shared base.** `cordial::testing::state_with_base(dir)` starts a state from the sysroot base and is an error when the base is off or cannot be made. `ensure_base` used to run the current executable to build the base, which for a test is the harness (exit 101), so every test fell back to a cold sysroot build without saying so. A process that is not `cordial` now builds it in itself. Two restored-state tests: 72 s to 35 s; one test 38 s to 17 s. About 16 more test files build their state with `SavedState::at` and have not been routed; check what a first run asserts before switching one.

**What is left, in order** (am16, the run before per-crate reuse): the per-crate passes are 124 s of 220, and 164 of their 231 s of query time is still reruns. The causes now are the
crate-wide impl tables: `for_body_` stale on `keyed` 18k, `ImplItems::of_` 10.9k, `TraitImpls::for_crate_and_deps_` 9.6k, `inherent_impls_for_crate` 4k; `direct_facts` on
`TraitImpls::for_crate_and_deps_` 7.9k, `ImplItems::of_` 7.8k, `trait_impls_for_crate` 3.1k. `ImplItems::of_` is "not backdated: the value is different" 13k times (impls whose
items a cfg gates), so some of it is real. A finer read of the impl tables (by trait, by self type) is the lever; it is a change to the vendored method resolution.

**How the log was read** (so the next run needs no new probe): `RUST_LOG='warn,cordial=info,cordial::cache=debug,salsa::stale=debug,salsa::persistence=info,salsa::execution=info'`
gives, per query, executions, `again`, and self time (`salsa::execution`), the cause of every stale memo (`salsa::stale`) and the run's stages (`cordial::cache`). Add
`salsa::backdate=debug` (460k events) for equal-or-different and `cordial::whole_module=debug` for who reads a module whole, **but aggregate `whole_module` while it is written:
it was 970 MB of a 1.2 GB log, and the temporary volume's quota (about 1.5 GB, not the 16 GB `df` shows) ended one run with exit 101**. An `info` baseline (`RUST_LOG=info`)
prints rust-analyzer's syntax spans by the million; use `warn,cordial=info`. The first run after installing a new binary is a cold analysis (the cache inputs name `cordial`).

## Update (2026-11-27): why an incremental run cost as much as a cold one, and what was fixed

Measured first (baselines marked with `cordial perf baseline`, cordial on itself, cold 396 to 409 s, warm 9 s, incremental 451 s). A one-line edit cost **more**
than a cold run. The causes, in the order they were found. Each was found by naming the reader with the library's own events and reproduced in a unit test before it
was fixed; none needed a large run to understand.

1. **A restored run fell back to cold.** Restoring a state that had a deleted tracked struct panicked ("restoring it panicked" in the run log, and no other sign):
   saving wrote only live values with the id of their *slot* (no generation), and restoring allocated them one after another. Fixed in `vendor/salsa`
   (`tracked_struct.rs`, `3f07fb86`, `104003a0`): every slot is saved with its real id, deleted ones go back on the free list, the restore errors are typed. Tests:
   `tests/salsa_deleted_slots.rs`. Effect: 451 s became 343 s against 409 s cold.
2. **The projections of a crate's map were not persisted**, so the saved memos of what read the map were flattened to the persisted owner, and every flip found them
   out of date (`62ca9e76`). Persisting them made restored runs verify memos recorded in another cfg state, which ran rust-analyzer's queries on ids that name
   something only the other state has. Five panics (an impl's and a trait's items, a block's map, an attribute macro call, a call that is not in its file); each is
   reproduced in ten milliseconds in `nameres/tests/incremental.rs` by saving a memo in the state that declares the item, putting the cfg back, editing, calling
   `drop_regenerable_values` (which is what a restore leaves) and asking again; each answers "absent" now (`e34a06c1`). **Do not persist a firewall projection without a
   test of this shape.**
3. **Cordial read all of a crate's cfg in two places** (`999c1d62`): a debug event's text was built unconditionally in `populate::expanded_definition`, and
   `identity::macro_resolution` used `Crate::cfg`, which returns the options whole. 42,077 whole reads became 10,554 on elicit_doc. `tests/cfg_is_read_by_atom.rs`
   says nothing but `cfg_atom_enabled` reads them (`salsa::input_read` is the event).
4. **Whole-module reads** (`ff93e93b`, `81d40889`): the crate-wide impl indexes read every module whole; a module's impls are a key of their own now (`scope_impls`,
   `module_ids`, `impls_facet`), and "is this module in the map" is `has_module`, which reads no data.
5. **The flatten rule.** A query that is not persisted is replaced, in the saved memos of what read it, by the persisted inputs it read. So a non-persisted *firewall*
   (a small stable answer many things read) is not a firewall after a restore. Fixed for `module_declares` (`1e8b70e9`) and for the lookup of a generated definition
   (`generated_definition`, `393cbf27`, `09eb2e47`; the saved evidence of 30,825 functions had carried about 17,000 edges each through `resolve` and `generated_in`).
   The run record says what is flattened into what: `persistence.<ingredient>.breadth` (or `RUST_LOG=salsa::persistence=info`). **Read it for the next one.**

New events that answer "why did this run again" without a debugger: `salsa::stale` (memo and the input edge that made it stale), `salsa::backdate` (a re-run query's
verdict and why), `salsa::input_read` (who read a whole input field), `cordial::nameres` (which part of a crate's map differs, and how the cells and extras differ; why a
module was not found), `cordial::whole_module` (who reads a module whole, with the call site).

Also: `Present` and `Absent` (`queries.rs`, `cfba736a`): saved evidence is asked for only through a witness that the state in force declares the function;
`persisted_evidence` is private to its module.

**Open, in order of what the evidence says:**
- After all of the above, a run after an edit to one file on elicit_doc still found 7,777 memos out of date (11,435 before the projections were persisted, 40,207
  before that). The largest remaining groups are the crate-wide impl indexes re-running when a flip adds an impl (inherent to flips: the crate's impls differ),
  macro-argument and expansion queries, and `persisted_evidence <- crate_module_cells`. 180 of 2,142 functions are evaluated for a comment appended to a small
  file, and they are not that file's: find out why (the `cordial::semantic::reach` events name them).
- The save writes about 938 MB on every run (`0 of 109 ingredients unchanged`, 82 s of the 343 s). Not looked at.
- The baselines predate everything after `104003a0` and were taken on a loaded machine in part; re-record on a quiet one (`cordial perf workflow`).
- Rules learned the hard way this session: reproduce at the smallest level that can show the failure (a unit test) before touching anything; never commit a change
  that has only been checked at the small scale (the persisted projections were, and failed at cordial's); a run to *validate* is not a run to *understand*.

## Update (same day, later): sections 1, 2 and the blocked default switch are resolved

Commit `7e44ed70` committed the whole working tree and **made `Flips` the default**. The restored cross-crate test is green. The causes, in the order they were found and
fixed (each by the method in section 2): keyed floor (seed from the persisted cells at restore, `workspace.rs`); a whole-module `origin` read (`DefMap::module_origin`); and
`include_macro_invoc` being a non-persisted query over every module (now `persist`). The single-crate restore test had asserted `unless_kani` was unreached; it is gated by
`cfg(not(kani))` so it is legitimately evaluated again, and the assertion is only `ordinary` now. `verifying_a_workspace_with_everything_makes_no_functions_evidence_again` replaced the
"runs nothing" assertion (flips must make the file and crate lists it changed and put back once; what must not repeat is a function's evidence). Passing under the new default:
`hir_def` (513), `cfg_atoms` (43), `an_edit_between_runs_reaches_the_taken_up_contexts`, `a_restored_contexts_facts_name_the_ordinary_functions_they_call`, the edit-reuse cfg-context test,
the save-verification test, both restore tests, the in-process tests. **Not re-run since the default switch:** the rest of the suite that uses contexts (about 80 tests; 87 of 107 passed under flips earlier
in the day, the 20 failures are all deleted, restated or fixed). If one fails, apply the "what does a failure mean" rule before touching it.

**Next: Phase 3 deletion (section 3, step 3)**, stages (a) to (e), named tests only, then the doc correction (step 4) and one amenable run (step 5). The `cfg_context_mode` key is to be **removed**
(`copies` becomes an error). Everything in sections 1 and 2 below describes how the work got here; read it for the method and the traps, not as open work.

## 0. The goal, and where it stands

**Goal:** analyse cfg contexts by flipping the one base crate's cfg (`CfgContextMode::Flips`), correctly and without repeating
work, so that the copy design can be deleted (Phase 3) and cordial can run on itself (peak RSS must fit the machine).

**Done and committed this session** (all with tests, clippy clean):

| Commit | What |
| --- | --- |
| `207d850e`, `5c327294`, `eb0682d4` | An attribute path in code with no scope in the current cfg is "unresolved", not "not `instrument`". A cfg context that has the scope resolves it; the tracing inventory uses that. Fixes the 21 false `TRACING-MISSING-INSTRUMENT` findings flips gave in amenable (functions in `#[cfg(feature = "verus")]` modules). |
| `92d4d073` | `settle_ordinary` panicked ("cannot delete read-locked id") because a log line read every block before the bodies were made again. Removed. One 38 s test covers eight shapes. |
| `e6ad0255` | `function_declaration` and the impl/trait/enum ones are tracked queries returning a `bool`, so a name added to a module does not re-run what asked about one function. |
| `6ea69388` | Those four queries are `persist`ed (a restored process needs an old value to backdate against). |
| `d1348e38` | `SourceToDefCtx::fn_to_def` finds a module-level function from where it is written (`hir_def::declaration::declared_function`), instead of building the map of everything the module declares. |
| `33d89237`, `bc6dcc0e`, `744228df` | Test triage: deleted tests that asserted copy-design counters, internal events, or totals. See section 4. |

Effect: **in one process, a function that no flipped atom reaches is now evaluated once** (it was 3 times). Tests:
`a_function_no_flipped_atom_reaches_is_evaluated_once_by_a_run_that_flips_and_restores` and
`a_function_that_makes_a_call_is_evaluated_once_by_a_run_that_flips_a_gate_in_its_module` (both `tests/saved_contexts.rs`).

**Not done:** a *restored* process still re-evaluates a function that calls into a crate whose map was re-made.
`a_restored_run_does_not_evaluate_again_what_no_context_reaches_in_either_of_two_dependent_crates` is **red** (it asserts `ordinary`
and `helper` are not evaluated again). That is the open problem (section 2). The default is still `Copies` (see section 3).

## 1. Uncommitted work in the tree (nothing here has had a clippy run since the last edits)

`git status`: `src/loader/database/options.rs`, `src/loader/database/session/workspace.rs`, and
`vendor/{ra_ap_hir,ra_ap_hir_def,salsa}`. Four independent things:

1. **`options.rs`: `#[default]` moved from `Copies` to `Flips`.** Do not commit until the kept tests (section 4) pass under it. With it, the
   restored cross-crate test is red.
2. **Seed the previous map from the persisted cells at restore** (the fix for the keyed floor, section 2).
   - `vendor/salsa`: `Ingredient::live_struct_ids`, `Zalsa::live_struct_ids`, `salsa::plumbing::live_struct_ids(db, name)`.
   - `hir_def/nameres/previous.rs`: `Previous` has a second field (`Seeds`), `seed_from_cells`, `take_seed`; `forget_all` (test only).
   - `hir_def/nameres.rs`: `pub fn seed_previous_maps_from_cells(db: &mut dyn SourceDatabase)` (seeds, then `synthetic_write` to begin a
     revision), and `crate_local_def_map` uses `recall(..).or(seeded)` as the "before" for `touch_changed_names`.
   - `session/workspace.rs`: calls it right after the saved database is deserialized, before `load_workspace_into_db_with_vfs` writes anything.
   - Unit test: `resolving_a_path_into_another_crate_does_not_run_again_when_a_name_is_added_to_a_root_after_a_restore` (`hir_def`, 10 ms).
     It was red, is green, and is the best demonstration of the mechanism.
3. **`module_origin`**: `ModuleOrigin` gained `definition_source_file_id`, `definition_source_range`, `declaration_source`,
   `declaration_source_range` (`ModuleData` delegates); `DefMap::module_origin(db, id)` reads only the cell's `origin` field. Call sites switched in
   `attrs.rs:420`, `has_source.rs`, `semantics.rs`, `diagnostics.rs`. Unit test: `asking_where_a_module_comes_from_does_not_run_again_when_a_name_is_added_to_it`.
   `hir_def` 512/512 and `cfg_atoms` 43/43 pass with 2 and 3. Not touched: `symbols.rs:542`, `decl_check.rs:175`, macro expansion tests.
4. **Instrumentation** (keep): target `cordial::whole_module` at DEBUG. `try_module_data` and `DefMap::modules` log, for workspace crates only, the module
   or crate, the call site (`#[track_caller]`, also on `Module::children`, `Module::scope`, `ChildBySource`) and the top query frames.
   `cordial::def_map` INFO says how many crates and modules the restore seed took.

Suggested: finish the diagnosis below, run `cargo clippy --tests -- -D warnings` once, then commit whole files (one commit is fine;
`memory/feedback_fast_commits.md`).

## 2. The open problem and the evidence

**Symptom (restored process):** `ordinary`, a function that calls a function of another crate and reads no flipped atom, is evaluated again.
`salsa::stale` says its `direct_facts` memo is out of date because a **module cell's `data` field** changed (keys 82608/82609).

**Mechanisms verified in the code:**

- **Flattening** (`vendor/salsa/src/flatten.rs` header): before saving, every non-persisted query a persisted memo depends on is replaced by the
  persisted inputs it read. A memo can only be protected from a change by a *persisted* query in between whose answer is unchanged (backdating needs the
  old value). This is why `function_in_scope` had to be persisted.
- **Keyed floor** (`vendor/salsa/src/keyed.rs`, `hir_def/nameres.rs::touch_changed_names`): with no previous map, `touch_all` raises the crate's floor and every
  name read of that crate is stale. A restored process has no `Previous`. That was the first cause; item 2 above fixes it, and the `keyed` edge no longer appears in
  `salsa::stale`.
- **Tracked structs must be re-made before they are read in a revision.** Reading old cells inside the map query broke the remake (the new function was missing
  from the map). Hence the seed is taken at restore, then a revision is begun. Do not move the seed into a query.
- A `ChildBySource` for a module reads the whole scope; `fn_to_def` no longer uses it for module-level functions (`d1348e38`).

**Current lead (not yet confirmed):** the remaining `data` edge is flattened from a non-persisted query that **enumerates all modules of the user's crate** via
`DefMap::modules` (which reads every cell's `data`). The last diagnostic listed the enumerators of workspace crates reached in the test:
`trait_impls_for_crate` (hir_ty `method_resolution.rs:753`, persisted, so a firewall already), **`include_macro_invoc`** (`hir_def/src/lib.rs:1632`),
`crate_functions`/`crate_files` (cordial enumerations, not on the facts path). `include_macro_invoc` is a direct dependency of `ordinary`'s `direct_facts`
(it is in the `read_in_order` list). **First thing to check:** is it persisted? If not, it is the likely culprit; the fix is the same pattern as
`function_in_scope` (a persisted query returning a small answer, or a keyed read), proved first by a `hir_def` unit test (wrapper query +
`db.log_executed`, see `nameres/tests/incremental.rs`, the `asks_*` helpers). Other non-persisted candidates on `ordinary`'s dependency list:
`fn_sig_for_fn`, `InferenceResult::for_body_`, `Body::with_source_map_`, `trait_environment_query`, `TraitSignature::of_`, `ImplSignature::of_`,
`impl_trait_with_diagnostics`, `GenericPredicates::query_with_diagnostics_`, `TraitImpls::for_crate_and_deps_`. Verify with
`#[salsa::tracked(persist)]` grep before assuming.

**Method that worked (use it, do not guess):** (1) minimal red test; (2) name the reader with `cordial::whole_module` / `cordial::semantic::reach`
(`direct_facts` events carry the function name, crate and `read_in_order`) / `salsa::stale`; (3) reproduce the principle in a `hir_def` unit test (ms);
(4) fix; (5) confirm with the integration test. Two hypotheses were falsified this way (path resolution is keyed correctly; `lang_items` is already persisted).

**What cannot be fixed, and is not the goal:** a restored flips run cannot compute *nothing* for its contexts. A process holds one value per query, so what only the
flipped context has (`harness`) and the lists that differ (`file_items`) are evaluated once on re-entry. The two restore tests were restated accordingly (section 4).

## 3. Phase 3 plan (agreed order, with Erik)

1. Instrument-attribute fix, flips only. **Done.**
2. Make flips the default. **Blocked** on the kept restore/verify/edit tests passing, or on Erik deciding to accept the restored-run cost.
3. Remove the copy design in stages, named tests only: (a) `CfgContextMode::Copies`, the `cfg_context_mode` config key (**remove it; `copies` becomes an error**), the copy branches
   in `contexts/pass.rs` and `leaves.rs`, `copy_functions.rs`; (b) `context_shares.rs`, `shared_copies`, `SavedContext`; (c) `add_context_crates` and the copy half of `ContextCrates`,
   the `item_key.rs` copy-root mapping (`original_path`, `copy_root_of`); (d) vendor: `Crate.canonical`, the `shared_modules` query; (e) copy-only tests.
4. Correct `contexts-as-flips.md` Phase 3: `contexts/{flips,gates,reuse}.rs` are **used by flips** (`Flips`, `Reach`, `Classified`, `Leaves`, `moves_modules`, `flipped_names_of`) and stay; in
   `nameres/shared.rs` only the `shared_modules` query goes (`close_over`, `split`, `report` are used by map reuse). The parity gate was **waived** (copies is itself wrong on the tracing
   findings), and the oracle is the source. Record that.
5. One amenable flips run, findings judged against the source for the three groups below.

**Amenable findings, three groups** (copies run 5.32 GB / 2.49M queries; flips 4.67 GB / 2.19M; flips ran without a panic):
1. 21 extra `MISSING-INSTRUMENT` in flips: **fixed** (section 0).
2. 2 extra `PROOF-INSTRUMENT` in flips (`KaniVerifier::name`, `CanaryVerifier::name`, which carry `cfg_attr(not(kani), instrument)`): **open, a policy question** (`is_forbidden_instrument` flags any
   instrument on a proof-only function, even a gated one). Flips now recognises them as instrumented; the rule may be what is wrong. Not checked with a fresh run.
3. 2 findings copies has and flips lacks (`ChronoVerifier::name`, `JiffVerifier::name` as missing; the source has the gated instrument): **copies is wrong**; leave it.

## 4. Tests: what is kept and why

Rule Erik set: **keep a test only if a failure means a user-visible regression (wrong findings, too much memory, repeated work named by function). Delete counter, event and total
assertions. Budget one projection (about 20 s, the sysroot load) per test.** Deleted this session: the copy-design counter tests, three fallback-event tests, the `<40` and
"steps allowed" restore tests, three of four save-verification variants, the two `memory_pressure` metric tests, the eight-shape duplicate. Kept:

| Test | Time | State |
| --- | --- | --- |
| `hir_def` (whole crate), `cfg_atoms` | 1.3 s, 0.6 s | green (512, 43): the soundness oracle, run it after any `hir_def` change |
| `tests/instrument_identity.rs` (2) | 27 s | green |
| `tests/flipped_instrument_evidence.rs` | 22 s | green (feature-only module, alias, look-alike, guard) |
| `tests/saved_contexts.rs`: the in-process call test, the in-process no-atom test, `a_restored_run_does_not_evaluate_again_a_function_the_context_does_not_reach` | 35 to 60 s | green |
| `tests/saved_contexts.rs`: `..._in_either_of_two_dependent_crates` | 60 s | **red under Flips** (the open problem); green under the committed Copies default |
| `tests/verify_before_save.rs::verifying_a_workspace_with_everything_runs_nothing_again` | ? | **not run under Flips since the changes** |
| `tests/edit_reuse.rs::an_edit_to_a_body_computes_the_functions_of_its_file_when_the_crate_has_a_cfg_context` | ? | **not run under Flips since the changes** |
| `tests/context_flips.rs::no_shape_of_what_only_a_flipped_context_has_is_read_after_it_is_gone` | 38 s | green |

## 5. How to work (Erik's rules, learned the hard way this session)

- **Efficiency is not optional.** Before any build, test or run, know which decision it settles that reading code or existing logs cannot. One named test per command, never a battery, never "to see
  whether four pass". A cordial integration test costs at least 20 s; a `hir_def` unit test costs 10 ms, so prove ideas there first. Do not wait on a slow background run when you can do something useful.
- **No blame game.** On a red test, go straight to its cause with the tracing. No A/B runs, no swapping files to ask "was it already like this".
- **Prove, don't speculate.** A plan needs a minimal red repro first; a fix needs a unit test that is red for the stated reason. Erik rejected speculative plans repeatedly.
- **Commit fast:** one `cargo clippy --tests -- -D warnings` on the finished tree, then `git add` whole files and commit; never move tests in and out of files, never rebuild to commit. Never commit a red test.
  No `git stash`/`reset`/`checkout` swaps; only add/commit/status/diff/log/show.
- `cargo nextest run --test X name` (one `--test`, a name filter). Pipe through `rg` only to trim output; the harness truncates long output in the middle, and failure output includes the log, so print the assertion
  with `rg -A`. **The scratchpad directory vanished mid-session; do not redirect into it.** Never write cordial output to `/tmp`; the store is `~/.cordial/<project>/`.
- **Logs:** use `RUST_LOG` with bounded targets (`cordial::whole_module=debug`, `cordial::semantic::reach=debug`, `salsa::stale=debug`, `cordial::def_map=info`) and `--no-capture`. Never `RUST_LOG=debug` globally
  (it produced a 206 GB log once). Every id in a log carries its name.
- No `cargo fmt` (it reformats the whole workspace including vendor); no new `#[allow]`; tracing instead of prints; not a Python repo (no scripts in the tree).
- For an amenable run: `cordial clean -p amenable` is fine; the flips layer is `~/.cordial/cordial.toml` with `cfg_context_mode = "flips"` and **must be removed afterwards** (it is absent now).
  One run, filtered logs, say what it decides first.
- Memory notes (`~/.claude/projects/.../memory/`) are advisory, and Erik has said they do not change behaviour; do not add rule entries.

## 6. Next steps, in order

1. Check whether `include_macro_invoc` (`hir_def/src/lib.rs:1632`) and the other non-persisted enumerators above are persisted; write the `hir_def` unit test that shows the one that re-runs after
   `forget_all` + `seed_previous_maps_from_cells` + a flip; fix it (persisted firewall query or keyed read); re-run the red restored test (60 s).
2. Gate (`clippy --tests`), commit the uncommitted work (section 1), leaving `options.rs` out until step 3.
3. Run the two "not run under Flips" tests once each. If green and the restored cross-crate test is green, commit the default switch and begin Phase 3 deletion (section 3).
4. If a restored flips run still cannot reach the goal, tell Erik the measured cost (functions re-evaluated in the flipped crates) and let him decide, rather than tuning thresholds.
