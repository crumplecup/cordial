# Native variant retention work

This standalone package measures retention of equal-sized star and chain query
graphs against Cordial's locked Salsa revision. It needs neither Cordial nor
rust-analyzer. Each native query creates a persisted tracked output. An unused
accumulator activates native retention; no diagnostics are emitted.

From Cordial's root, run:

```sh
cargo test --manifest-path tests/repros/variant-retention/Cargo.toml --locked --test work -- --exact native_variant_retention_scaling --ignored --nocapture
```

Use the checkout's test runner configuration as usual. The measurement is ignored
by default. It verifies query results and that every variant was kept, and counts
input serialization calls during retention. It deliberately does not assert the
current work count or a timing threshold. All ten cases completed in 3.07 seconds
in the standalone diagnostic run, excluding compilation.

The [issue diagnosis](../../../docs/issues/cfg-variant-retention-runtime.md)
records the observed counts, integration evidence, and options for reducing work.

## Detached layer roots

The `layer_roots` test target checks the root walk used by type GC. Its resident
output control runs normally. The ignored diagnostic asserts that a borrowed
output held in a detached memo layer remains a root until the layer is dropped:

```sh
cargo test --manifest-path tests/repros/variant-retention/Cargo.toml --locked --test layer_roots -- --exact detached_layer_outputs_remain_gc_roots --ignored --nocapture
```

It currently fails with `detached={100}, restored={200}`. Addresses are symbolic;
the test frees and dereferences nothing. See the
[root-coverage diagnosis](../../../docs/issues/detached-layer-gc-roots.md) before
adding automatic type collection to Cordial.
