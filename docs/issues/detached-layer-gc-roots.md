# Detached memo layers are absent from the GC root walk

Status: reproduced on Salsa `757c9e037a9825c02917558486ffad9ef60cbdda`,
which is both Cordial's pin and the neighboring Salsa checkout's current HEAD
at investigation time. The neighboring RA checkout and Cordial's RA pin are
`36c3e15f09f406456c5a2eeb32004f8a24303407`.

This blocks adding type garbage collection while Cordial retains a flip layer.
Cordial currently does not call `collect_ty_garbage`, so this investigation
does not establish corruption in its existing execution path.

## Reproduction and observations

The standalone [root-walk reproduction](../../tests/repros/variant-retention/tests/layer_roots.rs)
uses Salsa alone. A borrowed query output implements the native `Handle`
contract through `salsa::handle!`. Its addresses are symbolic integers: the
test never frees or dereferences an allocation and does not run RA's collector.

From the repository root:

```sh
cargo test --manifest-path tests/repros/variant-retention/Cargo.toml --config target/test-memory-limit.toml --locked --test layer_roots -- --exact detached_layer_outputs_remain_gc_roots --ignored --nocapture
```

The runner config is an ignored local file; use the usual test runner outside
this checkout. The diagnostic is explicitly ignored because its desired root
coverage assertion fails on the pinned fork. The resident-output control runs
by default.

The test performs these operations:

1. Read an ordinary output with address `100`. The exclusive root walk finds it.
2. Record a memo layer, change the input, and read an output with address `200`.
3. Restore the ordinary input and end recording. The returned layer is nonempty.
4. Obtain `Exclusive` and `Sole` successfully while that detached layer exists.
5. Walk the roots: only `100` is found.
6. Restore the detached layer. Its output is now found as `200` and reads as `200`.

The failing assertion reports `detached={100}, restored={200}`. The initial
diagnostic execution completed in 0.03 seconds, excluding compilation. Thus the
missing value is owned and restorable, but invisible during the interval when
the host holds the layer. This is a root-coverage reproduction, not a measurement
of reclaimed bytes or an observed use-after-free.

## Relevant ownership paths

In the neighboring Salsa repository:

- `src/zalsa.rs::end_memo_layer` moves displaced memo allocations into
  `MemoLayer::entries`; retained tracked fields can also live in
  `MemoLayer::fields`.
- `MemoLayer` stores erased allocations and a storage nonce. It has no database
  borrow and no public tracing operation. Returning it transfers ownership
  outside the database's ingredient traversal.
- `src/zalsa/exclusive.rs::ExclusiveMemos::trace_handles` visits ingredients.
  Input ingredients in `src/input.rs::trace_values` visit the memos currently
  installed in their slots. This walk does not visit the detached layer above.
- `src/database.rs::Exclusive::sole` excludes other database storages. A detached
  layer does not count as another storage, as the reproduction verifies.

In RA, `crates/intern/src/gc.rs::collect_garbage` traces through `Exclusive`,
obtains `Sole`, and then sweeps unmarked, uncounted pooled values.
`crates/hir-ty/src/next_solver/interner.rs::collect_ty_garbage` delegates to it.
The inference is that an uncounted solver handle held only by a detached layer
could be swept before that layer is restored. The symbolic reproduction proves
the omission without attempting that potentially invalid read.

In Cordial,
`src/loader/database/contexts/flip.rs::swap_back_the_ordinary_state` stores the
returned layer in `SourceDatabase::flip_layer`. A mutable borrow of
`SourceDatabase` between phases does not, by itself, prove that all retained
native outputs are included in the collector's roots.

## Solution options

1. **Keep retained layers inside their storage's root set.** Return an owning
   layer token backed by a storage registration, and trace its typed memo
   payloads and retained fields through their ingredients. Dropping or swapping
   the token changes that registration. This lets `Exclusive` retain its strong
   collection contract without requiring hosts to remember additional roots.
2. **Make outstanding layers prevent collection.** Add a native capability
   proving that all externally held allocations have been released or rooted.
   Derive it from storage ownership, rather than making each host track a
   parallel boolean. This preserves safety but postpones reclamation while
   layers are retained.
3. **Support explicit layer roots in a collection capability.** This needs
   storage-checked, typed tracing of both memo outputs and retained fields, plus
   a protocol that accounts for every outstanding layer. An optional slice of
   layers supplied by convention would leave the omission possible.

For Cordial, defer automatic collection until that contract exists. A separate
experiment could discard its retained layer before collecting, but must also
establish coverage of other retention paths and measure the cost of rebuilding
the discarded contexts. Dropping a cache is a policy choice, not a root-walk fix.

## Acceptance criteria

- The diagnostic either sees `200` while detached or cannot obtain the native
  collection capability until the layer is rooted or released.
- Cover retained memo outputs and tracked fields, including active recordings,
  kept variants, multiple layers, and storage mismatch rejection.
- Add an RA test that collects between context transitions and then rereads
  every restored borrowed result, with pool churn to expose stale entries.
- Verify layer drop and swap release their registrations and do not keep
  otherwise dead pool entries forever.
- Only then measure Cordial's collection time, retained pool size, and subsequent
  query work before choosing a production collection policy.
