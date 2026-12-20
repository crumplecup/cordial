# cordial

[![CI](https://github.com/crumplecup/cordial/actions/workflows/ci.yml/badge.svg)](https://github.com/crumplecup/cordial/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0%20OR%20MIT-blue.svg)](LICENSE-APACHE)

**Polite standards for code development.**

`cordial` is a plugin framework for local, regeneratable reports about whether a
codebase follows the etiquettes you care about. Its trait-based architecture
lets loaders, enrichers, probes, assessors, and reporters hook into a shared
graph IR so users can register custom lints without forking the tool.

Each **etiquette** is one polite standard. Quality etiquettes scan source.
Coverage etiquettes read rustdoc JSON and refresh the workspace cache when it
is missing or stale. Artifacts land under `~/.cordial/{project}/` (or
`--store-home` / `CORDIAL_HOME`) and are never committed to git.

## Start here

```sh
cargo install --path .
cordial instructions
cordial open -p <project>
cordial submit -p <project>
cordial submit -p <project> --tier all --deny-open
cordial clean -p <project> --dry-run
cordial explain
```

The analysis engine uses the rust-analyzer and Salsa forks configured in
`Cargo.toml`, with exact revisions pinned in `Cargo.lock`. Engine changes belong
in those forks; Cordial carries no vendored dependency sources.

Agents can follow `open`, `done` or `skip`, and `submit` to work through a
persisted list. `submit` verifies claims and builds the next list. Use
`cordial submit --tier all --deny-open` for the zero-open commit or CI gate.
`cordial clean` removes a project's generated cache, reports, and worklist;
`cordial clean --all` also covers other recognized stores and the shared
sysroot cache. [Running cordial](docs/running-cordial.md#store) describes what
is kept and how to preview a clean.
`cordial quality` runs source-quality etiquettes. `cordial coverage` runs
rustdoc-backed inventory etiquettes and rebuilds workspace rustdoc cache inputs
as needed. Artifacts land under `~/.cordial/{project}/findings/`.
Use `--deny-open` in CI to keep report artifacts while failing on unresolved
open action items from `quality-report.md`; inventory-only findings stay
report evidence and do not fail the gate.

## Reader paths

| Need | Read |
| --- | --- |
| Work through open items | `cordial instructions`, then [Running cordial](docs/running-cordial.md#agent-worklist) |
| Run the tool | [Running cordial](docs/running-cordial.md) |
| Understand built-in standards | [Built-in etiquettes](docs/built-in-etiquettes.md) |
| Build an etiquette or plugin | [Writing etiquettes](docs/writing-etiquettes.md) |
| Query the graph IR | [IR and queries](docs/ir-and-queries.md) |
| Review config knobs | [cordial.toml config](docs/planning/cordial-config.md) |
| Follow architecture | [CORDIAL_PLAN.md](CORDIAL_PLAN.md) |
| Track active plans | [PLANNING_INDEX.md](PLANNING_INDEX.md) |

Module-level docs for built-ins live on `src/etiquettes/*/mod.rs` and follow
the same What / Why / Flags / Ignores / Outputs / Config shape.

## Built-in standards

| Standard | Etiquettes |
| --- | --- |
| Error handling | `panics`, `error_sites`, `error_chain`, `internal_error_chain`, `foreign_error_types`, `foreign_error_attenuation` |
| Observability | `tracing`, `allows`, `doc_warnings`, `feature_warnings`, `crate_attrs` |
| API shape | `visibility`, `derives`, `pageantry`, `glob_imports` |
| Structure | `modularity`, `inline_tests`, `cli_layout` |
| Conditional code | `cfg_scatter`, `cfg_hygiene` |
| Proof hygiene | `verus_warnings`, `creusot_diagnostics`, `proof_patterns`, contract-bound rules in `antipatterns` |
| Coverage | `impl-coverage`, `trenchcoat`, `shadow`, `homecoming-std`, `amenable-std` |

Run `cordial explain <id-or-rule-id>` for the compiled explanation of any
etiquette or rule in the current binary.

## Library use

Register a built-in bundle or your own [`Etiquette`](src/etiquette.rs) on a
session. Plugins group related etiquettes.

```rust,ignore
use cordial::{PANICS_ETIQUETTE, SessionBuilder};

let session = SessionBuilder::new(project_root)
    .register(&PANICS_ETIQUETTE)
    .build();
```

See [Writing etiquettes](docs/writing-etiquettes.md),
[IR and queries](docs/ir-and-queries.md),
[custom plugin examples](docs/planning/custom-plugin-example.md), and
`cargo run --example custom_plugins --features impl_coverage`.

## Status

The documentation is organized from code contracts outward: extension traits,
module docs, built-in etiquette tours, runtime usage, and planning history. The
completed overhaul is tracked in
[Documentation overhaul](docs/planning/documentation-overhaul.md).

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.
