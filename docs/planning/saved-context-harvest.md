# What a file says in a context is a saved query

**Status:** phases 1 to 4 done (2026-12-04). Phase 5 (`extern_prelude_lookup`) is next.

Follows from [flip-held-structs.md](flip-held-structs.md), whose reproduction still grows with the untouched crate because of this. Open
list for the area: [flip-reuse-open-items.md](flip-reuse-open-items.md).

## Goal

After a small edit, a context reads again only the files whose answer can have changed. A run that changes nothing parses no file in any
context or leaf pass.

## Why it walks everything today

The context harvest (`SourceDatabase::harvest`, `src/loader/database/contexts/pass.rs`) and the leaf reading (`read_leaves`,
`contexts/leaves.rs`) are host code. For each file a context reaches they parse it, resolve each written `fn` (`sema.to_def`, or
`expanded_definition`), and then read facts. `FileResults` (`contexts/file_results.rs`) shares a file's reading between the contexts of one
run, in memory, and is gone with the process. Nothing about "which functions this file has in this cfg" is a query, so salsa can neither
verify it nor keep it by what it read.

Release record, amenable, 2026-12-02: harvest 6.1 s and leaf reading 6.1 s after a one-line edit; 21.7 s and 17.6 s after an edit in
`amenable_core`.

## Design

One persisted tracked query says what a file has, in the cfg in force:

```text
functions_of_file(db, key: (file, path)) -> Vec<WrittenFunction>
WrittenFunction { start: u32, end: u32, id: SemanticItemId bits, expanded: bool }
```

- It does what the harvest's inner loop does up to the definition: parse, each `ast::Fn`, `to_def` or `expanded_definition`, `identity`.
  `extract_file` (`scan_queries.rs`) already runs `Semantics` inside a tracked query.
- It takes no cfg and no context as an argument. The cfg in force is an input it reads, so a flip's result is captured at `end_context` and
  given back by what it read, as every other flip result is. No new invalidation rules.
- It holds no host state. The host maps `(path, range)` to a graph node (`FunctionNodes`), as it does now.
- It holds no facts. The host asks `evidence_of` for each function, which reads `persisted_evidence`, saved per item. The comparison with
  the ordinary build's facts (in the graph) stays in the host.

`SemanticItemId` is the id of the interned `ItemKey`, which is persisted and never reused, so it means the same in a later run of the same
state.

What stays host code: matching to nodes, the comparison, call edges, `record_trait_implementation` and `locate` (both read saved queries).

### What becomes of `FileResults`

It shares one reading between contexts that change the same of what reaches a file. Kept results do that by what was read, so it may be
redundant afterwards. Keep it until a measurement on the reproduction says it saves nothing; removing it is its own change.

## Phases

Phase 1 is `src/loader/database/file_functions.rs`, exported for tests as `cordial::testing::functions_of_file_for_tests`; its tests are at
the end of `tests/cfg_atoms.rs` (fast: ordinary and flipped answers, kept across flips, found again after a function moves, and gone
when the parent stops declaring the file). Not covered by them: a function found through an attribute macro's expansion (`expanded`), a
macro changed in another file, and a file in two crates. Phase 2 puts the first under the existing parity suites.

Learned: a syntax node includes the comments before it, so a function's `start` is where its leading comment begins.

Each phase: a failing test first, the smallest that shows it.

1. **The query.** `functions_of_file`, unused by the pass.
   - Parity: on a fixture with a plain function, one under an attribute macro, one made by a macro, a module only a context declares and a
     `#[cfg]`-gated function, the query gives what the harvest's loop gives, ordinary and flipped.
   - Reuse: flip, capture, flip again: the query does not execute. After moving a function within its file: it executes, and says the new
     range.
2. **The harvest reads it,** for the files it reads and for the files it only scans for the ordinary build's functions
   (`activity.knows`).
   - `flipped_maps_parity`, `context_flips`, `flipped_impls_after_flips` unchanged.
   - `tests/untouched_crate_after_an_edit.rs`: `places_in` and `ast_id_map` no longer grow in `projection_contexts`.
3. **The leaf pass reads it,** for both of its walks.
4. **What else walks every file.** The observability merge (`merge_context_observability`, through `extract_file`, which is not saved) and
   `record_context_attributes` (files with unresolved attributes only). Measure on the reproduction first; plan them from what it shows.
5. **`direct_facts` not kept** when it read `extern_prelude_lookup`, which gives no number at capture.

Done when `tests/untouched_crate_after_an_edit.rs` passes and is committed.

## What could be wrong

| Risk | How it would show | Guard |
|---|---|---|
| `Semantics` answers from something salsa does not record, so the query is given back when it should run | Facts attached to a function that is not there, or one missing | Phase 1 reuse tests after edits that change resolution without changing the file: a `mod` removed from the parent, a macro changed in another file |
| A file in several crates is read through another one in a later run | Functions of the wrong crate's cfg | The query reads `relevant_crates`; a test with a file shared by two crates |
| `to_def` fails for a function and the host then errors (`workspace_source_facts_missing`) | A run that failed before still fails | Same behaviour as today; parity |
| Parsing inside a saved query keeps trees alive | Peak memory | Trees are the LRU's as before; read the memory watch in the reproduction's log |
| State grows by one result per (file, cfg) | Larger state | Results are lazy and chunked; spilling is step 2 of `flip-held-structs.md` |

## What phase 2 found

- The query also returns `hir::Function`, and the harvest asks `evidence_of_written` (`queries.rs`): the key is the id's, so no
  description is built, and the function is not looked up in its file again. `in_file`'s rebasing is done from the query's `start`.
- Two faults in capture (`keep_variants`), both with salsa tests: it read a reusable interned key that only an earlier context of the
  layer had asked for (a panic), and the first fix for that stopped capturing every query keyed on an input (`Crate`), which the impl tables
  are. A key is now asked `key_is_there` (interned and tracked struct keys can be gone; an input cannot).
- Still not tested: a file shared by two crates; a function found only through an attribute macro's expansion in the query itself.

## What phase 3 found

- The leaf read walked twice and primed with `evidence_of`, which builds each function's description (`places_in`). It is one list from
  the saved query now, primed by `evidence_of_written`. The fixture has a helper file for each module under `base/tests/support/`, so
  that what the leaf pass reads grows with `base`.
- `tests/context_parses.rs` states the property for restored runs and was failing in its own bookkeeping (a metric that is a level can
  fall; its subtraction overflowed). It passes: a restored run parses nothing for the passes over contexts.

## What phase 4 found

Measured on the fixture with every region counted: no flip region grew (the observability merge and attribute recording among them). The
ordinary pass parsed every file in every run, to check for syntax errors, in two places and for nothing else:

- `prime_extraction` and `project_panics` asked `parse_errors`.
- `project_declarations` took each file's parsed tree and line index and threw them away; it already builds the graph from the saved
  `file_items`.

Both ask the saved `file_has_syntax_errors` (`scan_queries.rs`) now, and the error itself only of a file that has errors. The fixture
asserts that the whole projection parses nothing more for a bigger untouched crate. Each file's line index is still made, from its text.

Other collectors still take a tree and line index per file through `declaration_source` (error sites, chains, compliance, types, verus):
they run only with their features and were not on the fixture's path.

## Not in this plan

- Spilling kept results and held structs under memory pressure (`flip-held-structs.md`, steps 2 and 3).
- The ordinary (unflipped) pass's own walks.
