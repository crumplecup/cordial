# Removing a module panics while verifying persisted memo dependencies

Status: Cordial locator correction validated, including the original workflow.
Generic native deleted-key verification remains a separate obligation.
Suggested priority: high (persistence correctness and availability).
Historical snapshot: Cordial `dd086683`, RA `36c3e15f09`, Salsa
`757c9e037a`; full revisions are in [the index](README.md).

## Reproduction and observed behavior

```sh
cargo test --config target/test-memory-limit.toml --locked --test restored_module_data an_undeclared_module_contributes_no_saved_function_facts -- --exact
```

The [test](../../tests/restored_module_data.rs) saves a project containing
`mod inner`, `inner::b`, a caller of `b`, and an unaffected `spare` module. It
then removes the `inner` declaration and the call, leaving `inner.rs` on disk.
The required result has no function facts for `b`, while `untouched` from
`spare` remains. Both compared project analyses start from the shared sysroot
base; the edited saved-project analysis must actually restore its project.

The edited restored run panics during verification before it can complete
the comparison. An isolated process reproduces it, as does the complete target.
The worker is named `cordial-verify-0`, and the panic is:

```text
write lock taken; value leaked across threads or user functions not deterministic
```

The failure is not a retired per-module decode-count expectation. Removing a
valid module declaration must not prevent saving the remaining project facts.

## Established failure path

The backtrace, abbreviated to the relevant dependency edge, is:

```text
verify persisted function_in_scope memo
  deep_verify_memo / verify dependency edges
    maybe_changed_after<module_declares>
      memo_slot<module_declares>
        memo_table_for<hir_def::ModuleIdLt>
          Slot::memos
            acquire_read_lock_slow -> panic
```

[Cordial's module_declares](../../src/loader/database/declaration.rs) was a
persisted query keyed by `ModuleIdLt<'db>`. Its body first checked
`Database::existence`, returning `None` for an absent module. Call-site checks
also protect ordinary declaration traversal. Neither protects dependency
verification: Salsa looks up the key's memo table before executing the body,
and verification may not execute it at all.

[The parallel verification path](../../src/loader/database/saved.rs) clones
the database into attached Rayon workers, certifies memo closures, and verifies
remaining memos with `verify_memos_without_running`. Preventing query bodies
from running does not prevent access to a tracked key's slot metadata.

## Diagnosis and limits

RA's [ModuleIdLt](../../../rust-analyzer/crates/hir-def/src/lib.rs) is a
persisted tracked output. Its `ModuleId` alias uses a static lifetime; the
`to_static` documentation warns that deleted IDs can panic on access. An old
identity is not proof that the current definition map still declares a module.

Salsa's [maybe_changed_after](../../../salsa/src/function/maybe_changed_after.rs)
obtains `memo_slot` before deep verification.
[memo_slot](../../../salsa/src/function/memo.rs) obtains the tracked key's
memo table. In [tracked_struct](../../../salsa/src/tracked_struct.rs),
`Slot::memos` acquires a revision read lock; `acquire_read_lock_slow` panics
when `updated_at` is `None`.

That state is also used by deleted outputs. The
[Existence enum](../../../salsa/src/existence.rs) explicitly distinguishes
`Deleted` (creator reran without the output; slot awaiting reuse) from
`Replaced` (slot reused at another generation). The
[slot metadata implementation](../../../salsa/src/tracked_struct/slot.rs)
interprets `updated_at == None` as deleted when checking existence. Therefore
the panic text alone does not prove an actual thread leak or nondeterministic
query. The historical run did not capture the slot state at the panic. The
focused reproduction below establishes a deleted-key cause with serial
verification, independently of parallel scheduling.

### Focused reproduction and Cordial correction

On 2026-12-19, a Cargo-free native fixture reproduced the same stack in 0.13 s
against Cordial's declaration boundary at `7b77a5ec`. It saves a nested module
and an unaffected sibling, restores the native database, removes the nested
module, reruns its definition-map creator, and verifies saved memos without
running their bodies. The revised regression explicitly establishes
`Existence::Deleted` before verification. This establishes a deleted-key cause
in the focused fixture; no parallel race is required to reproduce it.

The persisted module-scope query now takes an interned `CrateModuleKey`: a
registered crate input and a full vector of native module names. It resolves
that address against the current crate map and returns absence for a missing
path. The resolved native identity must still match the retained handle before
its declarations are accepted; a replacement at the same path is insufficient.
This locator belongs to the persisted native database, not an arbitrary other
database, and is never itself a capability proving current membership.

The audit found that this query serves only crate-level modules, including
nested modules. Body-local modules retain their separate block-membership path
and do not create crate-scope query keys. Function, impl, trait, and enum scope
queries keep their interned item keys and incremental bool cutoffs. Their reads
of module fields remain guarded; native tracked-field verification classifies
deleted/replaced fields as changed rather than requesting the tracked key's
memo table. This removes the failing Cordial memo-key edge throughout those
scope paths, rather than filtering one top-level list.

[Six focused regressions](../../tests/persisted_module_locators.rs) pass in
0.07 s: serial and parallel removed-module verification after restore, cfg
removal, equal leaf names under different parents, unchanged function membership
after a scope addition, and body-local module routing. The five retained-owner
regressions also pass. The original saved-project reproduction passes unchanged
in 558.68 s: it requires project restoration and compares the remaining facts
against independent current analysis. Default all-target and minimal-feature
library checks pass. Native queries keyed by deletable
outputs, including block maps, still need generic deleted/replaced-key handling;
this change does not claim to repair Salsa's verification contract.

The Salsa history includes `63330485`, which changes `Slot::memos` to take
proof of the current revision. That revision capability is useful, but evidence
of the current revision does not by itself establish that a persisted key still
names a live output of the same generation. Preserve that distinction when
designing a fix.

## Solution options

1. **Change Cordial's persisted query key (implemented).** Use a stable interned module
   locator that can survive module removal, then resolve it against the
   current crate/block map inside the query. A missing module becomes `None`
   before any live tracked fields are accessed. The locator needs enough
   structure for nested and body-local modules; a name string alone is not
   sufficient. Audit the persisted function/impl/trait scope queries and their
   edges so removed modules cannot be reached indirectly through another key.
   Keep the bool cutoffs that prevent unrelated scope edits from propagating.
2. **Model stale keys explicitly in Salsa verification.** Resolve a persisted
   tracked key into either a storage-bound live-key capability or an explicit
   deleted/replaced state before accessing its memo table. Deleted/replaced
   dependency keys must report changed/unverifiable, not be certified as
   current. Generation and concurrent deletion rules must be enforced by the
   capability, not by a detached check followed by an unguarded access.
3. **Retire stale ownership edges before verification**, if the fork exposes
   an appropriate exclusive-phase ownership operation. This requires proving
   that dependent memos and their edges are retired consistently. Filtering
   only the top-level memo list is insufficient: a remaining memo can still
   traverse an edge into `module_declares` for the removed module.

The first option repairs Cordial's key contract; the second can make generic
persisted dependency verification robust as well. They may both be useful.
Do not remove the read-lock invariant, catch and ignore this panic, or assume
one worker makes stale IDs valid. Serial verification is a diagnostic to run,
not a demonstrated fix.

## Acceptance criteria and next reproduction

- Keep the original end-to-end test: no saved evidence for `b`, unaffected
  `untouched` still present, and no panic or silent cold fallback.
- Add a minimal Salsa reproduction: persist a query dependency keyed by a
  tracked output, restore, rerun its creator without that output, then verify
  the old dependent memo without executing its body.
- Exercise both deleted and generation-replaced slots, serial and parallel
  verification, ordinary modules, cfg-removed modules, and body-local blocks.
- Absent keys produce an explicit stale/changed result; live keys retain the
  revision/storage evidence needed for safe access.

No neighboring repository changes or panic suppression are included here.
