# Retained block checks parse restored file text before it is available

Status: inactive-owner correction implemented; active-source readiness remains open.
Suggested priority: high (Cordial integration / availability).
Observed with Cordial `b494dfe8` and the typed-call-provenance working tree;
RA `36c3e15f09f406456c5a2eeb32004f8a24303407`, Salsa
`757c9e037a9825c02917558486ffad9ef60cbdda`.

## Reproduction and observed behavior

Two assertions in [strategy_call_resolution](../../tests/strategy_call_resolution.rs)
originally failed before they could assess namespace trust:

```sh
cargo test --config target/test-memory-limit.toml --locked --test strategy_call_resolution imports_attributes_macros_and_extern_aliases_keep_names_unresolved -- --exact
cargo test --config target/test-memory-limit.toml --locked --test strategy_call_resolution root_namespace_ambiguity_reaches_other_source_modules -- --exact
```

The first analyzes imports, extern aliases, attributes, and macros while requiring
conservative source-call resolution and retained semantic edges. The second
requires root namespace ambiguity to reach a child module. Both exercise the
production Session workflow, including priming retained declarations.

Both tests also failed when run from a source archive of the unchanged
`b494dfe8` checkpoint (0 passed, 2 failed, 3 filtered out). This rules out the
call-origin changes as the introducing change. It does not establish which
earlier commit introduced the failure, nor which file remained unloaded.
The assertions remain enabled and unchanged.

The panic is:

```text
a file's text was not in memory and has no source to read it from
(a file that a saved database held, and that was not loaded again)
```

## Established failure path

```text
project_selection
  prime_declared_roots
    block_declaration -> block_exists
      ast_id.file_id.ast_id_map
        parse_or_expand -> EditionedFileId::parse_
          FileText::text -> FileContents::get -> panic
```

[Cordial's block_exists](../../src/loader/database/declaration.rs) establishes
slot existence, enclosing module membership, and then source AST membership.
The final check was introduced in `fcf9b82f` to reject retained block identities
whose source no longer exists. Requesting that AST map can require parsing.

[prime_declared_roots](../../src/loader/database/contexts/flip.rs) enumerates
all memo keys for `block_def_map`, alongside impl, trait, and enum queries.
It does not first restrict those keys to files that the current workspace load
has made available. A retained key and a present declaration map do not prove
that its text can be read.

The RA fork's [FileContents](../../../rust-analyzer/crates/base-db/src/file_contents.rs)
intentionally represents a restored text using only its length and hash.
`unloaded` creates neither resident bytes nor a reload path. `get` requires
one of those sources and panics if both are absent.
[The file setters](../../../rust-analyzer/crates/base-db/src/lib.rs) adopt
matching text when loading it, without invalidating unchanged inputs.

[Cordial's restore path](../../src/loader/database/session/workspace.rs)
restores database state and VFS path identities, then loads the current workspace
onto that database. It can restore a shared base as well as a project state.
Restoring a path with no VFS contents reserves its identity; it does not
rehydrate its FileContents. The failing guard runs after workspace loading,
so some retained source was not covered by that load. The diagnostic below
establishes inactive ownership; its original workload and path remain unknown.

## Diagnosis and limits

A diagnostic run on 2026-12-19 established the failing owner's classification.
`root_namespace_ambiguity_reaches_other_source_modules` failed in 64.37 s with:

```text
block=Id(16f80) file=FileId(26) macro_file=false
root=SourceRootId(13) path=None krate=Id(1c14)
current_crate=false bytes=1716
```

The crate was absent from native `all_crates`, which includes graph crates and
registered tool-root crates. The source root no longer mapped that file to a
path. The retained module's old definition map nevertheless passed the previous
membership check. Adjacent warnings named a removed temporary `src/lib.rs`;
the diagnostic does not establish that warning's path as this file's original
path, or identify which earlier workload created the retained owner.

Cordial now establishes a private borrowed `CurrentModule` before accessing the
module's declaration scope or following its blocks. Its constructor checks slot
existence and registered crate membership. Inactive ownership has its own
`Absence::InactiveCrate` result. A persisted per-crate bool query stops unrelated
graph changes before they invalidate function consumers. This check lives in the
declaration boundary, including the persisted scope query, rather than only in
the top-level priming loop.

This capability deliberately does not promise readable source. Current crate
membership permits the existing AST membership check; it cannot prove that an
active source was adopted correctly or pin the bytes used by native parsing.

[Five focused regressions](../../tests/retained_declarations.rs) pass in 0.02 s.
They cover inactive cold owners, readable active cold text, source removal,
the per-crate incremental cutoff, and a native save/restore round trip. In the
restored case an inactive owner never requests its unloaded text; adopting the
matching source preserves the Salsa revision and allows the same retained block
to be used again. Both original workflows now pass unchanged: root namespace
(222.83 s) and imports/attributes/macros/extern aliases (317.95 s). Missing-path
warnings from earlier fixtures remain observable;
their originating workload has not been established.

This is an integration prerequisite exposed by the earlier source-membership
guard. RA's read contract is explicit; the observed panic alone does not show
that RA should have reloaded this file automatically.

A live Salsa slot, current module membership, and readable source are three
different facts. The block check currently establishes the first two before
performing an operation that requires the third. Call provenance is collected
later and does not occur in the failing stack.

This differs from the [removed-module verification failure](removed-module-verification-panic.md):
that issue reaches a deleted tracked key's memo table during Salsa verification.
This failure reaches FileContents while actively checking AST membership.

### Remaining native capability prerequisite

At RA `36c3e15`, `FileContents` clones share mutable resident state. `get()` is
infallible in its signature but panics for unloaded input, I/O failure, or a
changed length. `is_resident()` is only an observation; `drop_resident()` and
`make_cold()` accept shared references. Holding the returned text `Arc` keeps
those bytes alive but does not ensure a subsequent native `FileText::text()`
reads that same allocation. An outer immutable database borrow alone therefore
cannot establish the proposed readability promise.

A native fallible acquisition API should return a scoped guard associated with
the particular `FileContents` generation. It must preserve readable matching
bytes for native reads until the guard ends, coordinate with eviction, and
report unavailable or changed input as typed errors. Cordial can then resolve
active sources through its canonical loader snapshot, acquire the guard, and
require it for source-sensitive membership checks. Macro expansion and include
dependencies require their own inputs to remain covered; pinning only the
written call-site file is insufficient. No fork changes are made here.

## Solution options

1. **Filter or retire inactive retained roots before priming.** Establish the
   block's originating file and current workspace/context membership using
   non-parsing facts. Keys belonging to a no-longer-active source should be
   absent for current collection, or retired with their dependent ownership
   edges. Restricting only one top-level memo list is insufficient if remaining
   dependencies can still reach them.
2. **Represent source readiness explicitly.** Resolve a restored source
   identity into an owned/readable source capability or an explicit unavailable
   result before AST membership is queried. Keep slot existence and declaration
   membership as separate evidence. For active sources, an unavailable result
   should identify a loader invariant failure rather than silently omit facts.
3. **Rehydrate valid active sources at the loading boundary.** If tracing shows
   that a current source was missed, repair that load/adoption path. Use the
   saved hash and the canonical shared loader to establish the snapshot; do not
   install arbitrary disk text merely because a saved path still exists.
   Virtual and generated sources need their own reconstruction path.

The captured inactive owner is now rejected at the declaration boundary. Further
failures should capture the same identity, membership, and contents facts to
distinguish another inactive root from an active source adoption failure.

Do not remove the source-membership guard, weaken the namespace tests, catch
the panic as absence, or substitute an empty file. Those approaches would
discard the guarantees these tests are intended to establish.

## Acceptance criteria

- Both original workflow tests complete and retain their namespace and edge
  assertions.
- The retained-block source-removal regression remains covered.
- Save/restore tests include an inactive retained file and an active matching
  file: the former cannot force a source read, and the latter is adopted
  without unnecessary query invalidation.
- Unavailable text for a required active source has an explicit diagnostic;
  it cannot become a false proof of absence or an editable source location.
- Test both shared-base and project-state restoration, including cfg copies.

No fork changes or failure suppression are included in this report.
