# Generated session entry points expose a private configuration type

Status: reproduced on Cordial's pinned Salsa revision
`757c9e037a9825c02917558486ffad9ef60cbdda` on 2026-12-19. The neighboring
Salsa source has the same relevant expansion. This is an API adoption problem;
Cordial's local forwarding functions let the worker integration build and run.

## Reproduction

A public single-key tracked query works through its ordinary entry point, but
calling its generated `in_session` method from outside the producer module fails
to compile. The reduced example needs only Salsa's `macros` and `inventory`
features:

```rust
mod producer {
    #[salsa::input]
    pub struct Cell {
        pub value: u32,
    }

    #[salsa::tracked(returns(copy))]
    pub fn double(db: &dyn salsa::Database, cell: Cell) -> u32 {
        cell.value(db) * 2
    }
}

fn main() {
    let db = salsa::DatabaseImpl::default();
    let cell = producer::Cell::new(&db, 4);
    let answer = salsa::with_session(&db as &dyn salsa::Database, |session| {
        producer::double::in_session(session, session.adopt(cell))
    });
    assert_eq!(answer.unwrap(), 8);
}
```

`cargo check` reports:

```text
error: type `double_Configuration_` is private
  --> src/main.rs:17:9
   |
17 |         producer::double::in_session(session, session.adopt(cell))
   |         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ private type
```

This was reproduced in the ignored `target/session-visibility` scratch package
against the pinned source, using
`cargo check --manifest-path target/session-visibility/Cargo.toml --offline --target-dir target`.
The scratch package is not a committed test fixture; the complete source above
is the reproduction. The same failure appeared when Cordial's declaration
projection called `tracing_inventory_file::in_session` directly.

## Diagnosis

In the neighboring Salsa repository,
[`components/salsa-macro-rules/src/setup_tracked_fn.rs`](../../../salsa/components/salsa-macro-rules/src/setup_tracked_fn.rs)
emits the visible query facade with `$vis`, then defines a private
`$Configuration` inside an anonymous constant. The single-key `in_session`
signature includes
`Branded<'db, 'brand, <Configuration as function::Configuration>::SalsaStruct<'db>>`.
The compiler rejects this private associated-type projection at the downstream
call site, even though it resolves to the public input type.

A control with a producer-local forwarding function accepting
`Branded<'db, 'brand, Cell>` compiles successfully against the same pinned
source. This preserves the proof without exposing the configuration projection.

The adjacent `in_query` signature also mentions private configuration
projections in its key and `Seared` output types. That is a source-based concern,
not separately reproduced here. The multi-argument `in_session` branch already
spells its input and output types directly and should be covered as a control.

## Options

1. Emit the concrete input type in the public branded-key signature, and the
   concrete output type in the public `Seared` signature. Keep ingredient
   configuration and native proof construction private inside the method body.
   The macro already receives those types; confirm all return modes and elided
   lifetimes before adopting this change.
2. Expose a deliberate public query-key associated type on the visible facade
   and use that public abstraction in generated signatures. This is a larger
   API decision and must avoid exposing internal configuration details.
3. Keep forwarding functions in each producer module. Cordial currently uses
   this approach for file-function and tracing-inventory reads. It preserves
   native session and key proofs, but requires boilerplate for public methods
   that appear directly callable.

Add passing compile coverage with producer and consumer in different modules,
and ideally different crates. Cover `pub`, `pub(crate)` and `pub(super)` queries,
both `in_session` and `in_query`, borrowed and copied returns, lifetime-bearing
keys and multi-argument queries. Existing cross-brand rejection must remain.
