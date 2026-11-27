//! The evidence of a method that a built-in derive synthesized is saved, and a restored run does not compute it again.
//!
//! `#[derive(Clone)]` makes a function that is written nowhere: it is found again from its description through the index of
//! what the crate's macros generated, and has a saved memo like any function. When the lookup could not say such a function (it
//! saved a definition as the id of a function, which a derive's method does not have), the description found nothing, and the
//! evidence of each of them was computed in every run, however little had changed: on elicit_doc, 597 methods of 600.

mod support {
    pub mod executions;
}

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::Path;
use support::executions::Executions;
use tracing_subscriber::prelude::*;

const LIBRARY: &str = "\
mod shapes;

pub fn ordinary() -> u8 {
    1
}
";

/// In a file of its own, so that the edit to `ordinary` is not an edit to the file the derive is written in.
const SHAPES: &str = "\
#[derive(Clone, Debug, PartialEq)]
pub struct Shape(pub u8);
";

fn run(root: &Path, saved: &SavedState) -> Result<()> {
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    session
        .project(&CrateTarget::new("derived", root), &[root.join("src/lib.rs"), root.join("src/shapes.rs")])
        .into_diagnostic()?;
    Ok(())
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_restored_run_does_not_compute_again_the_evidence_of_a_method_a_derive_made() -> Result<()> {
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='derived'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    std::fs::write(root.path().join("src/shapes.rs"), SHAPES).into_diagnostic()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    run(root.path(), &saved)?;

    // The edit is to the one function that is written: what the derive made is what it was.
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY.replace("    1\n", "    2\n")).into_diagnostic()?;
    let executions = Executions::default();
    let subscriber = tracing_subscriber::registry().with(executions.clone()).with(cordial::tracing_fmt_layer());
    tracing::subscriber::with_default(subscriber, || run(root.path(), &saved))?;
    let counts = executions.take();
    let evaluated: usize =
        counts.iter().filter(|(name, _)| name.ends_with("> function_evidence")).map(|(_, count)| *count).sum();
    assert_eq!(
        evaluated, 1,
        "only `ordinary` was edited, and its evidence is the one that is computed again; what a derive made (`clone`, `fmt` \
         and `eq`) is saved: {counts:#?}"
    );
    Ok(())
}

/// An integration test that includes a library's source file is a second crate with the same file, and the derive's methods are
/// described with the crate that defines them. Only that crate's index is asked: asking each crate that has the file made a
/// saved lookup for every one of them (23,000 on elicit_doc, with its thirty such tests), none of which a later run reads.
#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_derive_s_method_is_looked_up_in_the_crate_that_defines_it_and_not_in_each_that_includes_its_file() -> Result<()> {
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("tests")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='derived'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    std::fs::write(root.path().join("src/shapes.rs"), SHAPES).into_diagnostic()?;
    for name in ["first", "second", "third"] {
        std::fs::write(
            root.path().join(format!("tests/{name}.rs")),
            "#[path = \"../src/shapes.rs\"]\nmod shapes;\n",
        )
        .into_diagnostic()?;
    }
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    let executions = Executions::default();
    let subscriber = tracing_subscriber::registry().with(executions.clone()).with(cordial::tracing_fmt_layer());
    tracing::subscriber::with_default(subscriber, || run(root.path(), &saved))?;
    let counts = executions.take();
    let looked_up: usize =
        counts.iter().filter(|(name, _)| name.ends_with("> generated_definition")).map(|(_, count)| *count).sum();
    assert!(looked_up > 0, "not vacuous: the derive's methods were looked up: {counts:#?}");
    assert!(
        looked_up <= 12,
        "each of the four crates (the library and the three tests) has its own `clone`, `fmt` and `eq`, each looked up once in \
         the crate that defines it: {looked_up} lookups were made: {counts:#?}"
    );
    Ok(())
}
