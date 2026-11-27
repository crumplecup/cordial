//! What reads a crate's cfg asks about one atom at a time, and not for all of it.
//!
//! A query that reads the whole of a crate's options depends on every atom of them, so flipping any atom (which a cfg context
//! does, for each context) makes it run again, with everything that read it. Rust-analyzer asks one atom at a time
//! (`CrateCfg`, which answers through `cfg_atom_enabled`) and so does cordial: the only query that reads the options is that
//! one. A function with an attribute macro, in a crate with a cfg context, is the case that did not: a diagnostic built the
//! text of the crate's whole cfg for every expansion, whether or not it was said, and every function that had one depended on
//! it.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::sync::{Arc, Mutex};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

const ATTRIBUTES: &str = r#"
extern crate proc_macro;
use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn instrument(_arguments: TokenStream, item: TokenStream) -> TokenStream {
    item.to_string().replacen('{', "{ let _span = (); ", 1).parse().expect("valid items")
}
"#;

const APP: &str = "\
#[cfg_attr(not(kani), tracing::instrument(level = \"debug\"))]
pub fn ordinary() -> usize {
    1
}

#[cfg(kani)]
pub fn harness() -> usize {
    ordinary()
}
";

/// The queries that were running when the whole of a crate's cfg was read.
#[derive(Clone, Default)]
struct WholeReads(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for WholeReads {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Queries(String);
        impl tracing::field::Visit for Queries {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "queries" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut queries = Queries(String::new());
        event.record(&mut queries);
        if let Ok(mut all) = self.0.lock() {
            all.push(queries.0);
        }
    }
}

fn specimen() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    for directory in ["src", "tracing_attributes/src", "tracing/src"] {
        std::fs::create_dir_all(root.path().join(directory)).into_diagnostic()?;
    }
    let write = |path: &str, text: &str| std::fs::write(root.path().join(path), text).into_diagnostic();
    write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\ntracing = { path = \"tracing\" }\n[workspace]\n",
    )?;
    write(
        "tracing_attributes/Cargo.toml",
        "[package]\nname = \"tracing_attributes\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\nproc-macro = true\n",
    )?;
    write(
        "tracing/Cargo.toml",
        "[package]\nname = \"tracing\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\ntracing_attributes = { path = \"../tracing_attributes\" }\n",
    )?;
    write("tracing_attributes/src/lib.rs", ATTRIBUTES)?;
    write("tracing/src/lib.rs", "pub use tracing_attributes::instrument;\n")?;
    write("src/lib.rs", APP)?;
    Ok(root)
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn no_query_of_a_run_with_a_context_reads_the_whole_of_a_crates_cfg_but_the_one_that_asks_by_atom() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let reads = WholeReads::default();
    let subscriber = tracing_subscriber::registry()
        .with(reads.clone().with_filter(Targets::new().with_target("salsa::input_read", tracing::Level::DEBUG)))
        .with(cordial::tracing_fmt_layer());
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        let mut session = SourceDatabase::load_with(root.path(), &options).into_diagnostic()?;
        session
            .project(&CrateTarget::new("app", root.path()), &[root.path().join("src/lib.rs")])
            .into_diagnostic()?;
        Ok(())
    })?;
    let all = reads.0.lock().map(|all| all.clone()).unwrap_or_default();
    // A read in no query is the loader's own (it captures each crate's cfg to write it back); the query that asks by atom reads
    // the options, as it must. Anything else depends on every atom.
    let others: Vec<&String> = all
        .iter()
        .filter(|queries| queries.contains("query stacktrace") && !queries.contains("cfg_atom_enabled"))
        .collect();
    assert!(!all.is_empty(), "the reads of the cfg were seen at all, or the check below says nothing");
    assert!(others.is_empty(), "queries that read all of a crate's cfg: {others:#?}");
    Ok(())
}
