//! A comment edit evaluates no function again, whatever a cfg context gates in the crate.
//!
//! A restored run flips a cfg to read what only that context has. A gated impl of one trait changes the impls of the crate, and
//! what reads them as a whole (the facts of every function that calls a method) goes out of date for it, though the function
//! calls a method of another trait, and a comment cannot change what a function does.

mod support {
    pub mod executions;
}

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::Path;
use support::executions::Executions;
use tracing_subscriber::prelude::*;

/// Whether the crate has an impl that only the `kani` context has.
#[derive(Clone, Copy)]
enum Gated {
    /// An impl of a trait the function does not call a method of.
    SomethingToCatch,
    /// Nothing is gated.
    NothingToSee,
}

fn library(gated: Gated) -> String {
    let impl_of_another_trait = match gated {
        Gated::SomethingToCatch => "pub trait Other { fn other(&self) {} }\n#[cfg(kani)]\nimpl Other for Shape {}\n",
        Gated::NothingToSee => "",
    };
    format!(
        "pub struct Shape;\npub trait Area {{ fn area(&self) -> u8; }}\nimpl Area for Shape {{ fn area(&self) -> u8 {{ 1 }} }}\n\
         {impl_of_another_trait}\npub fn uses(shape: &Shape) -> u8 {{\n    shape.area()\n}}\n"
    )
}

fn run(root: &Path, saved: &SavedState) -> Result<()> {
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    session.project(&CrateTarget::new("gated", root), &[root.join("src/lib.rs")]).into_diagnostic()?;
    Ok(())
}

/// The function evidences a restored run computes after an edit that is only a comment, and the queries it executed.
fn evaluated_after_a_comment(gated: Gated) -> Result<(usize, String)> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    let text = library(gated);
    std::fs::write(root.path().join("src/lib.rs"), &text).into_diagnostic()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    run(root.path(), &saved)?;
    std::fs::write(root.path().join("src/lib.rs"), format!("{text}// only a comment\n")).into_diagnostic()?;
    let executions = Executions::default();
    let subscriber = tracing_subscriber::registry().with(executions.clone()).with(cordial::tracing_fmt_layer());
    tracing::subscriber::with_default(subscriber, || run(root.path(), &saved))?;
    let counts = executions.take();
    let evaluated = counts.iter().filter(|(name, _)| name.ends_with("> function_evidence")).map(|(_, count)| *count).sum();
    Ok((evaluated, format!("{counts:#?}")))
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_comment_evaluates_no_function_again_whatever_an_impl_of_another_trait_is_gated() -> Result<()> {
    cordial::init_tracing();
    let (quiet, _) = evaluated_after_a_comment(Gated::NothingToSee)?;
    let (caught, counts) = evaluated_after_a_comment(Gated::SomethingToCatch)?;
    assert_eq!(quiet, 0, "nothing is gated, and a comment evaluated {quiet} function(s) again");
    assert_eq!(
        caught, 0,
        "an impl of another trait is gated in the kani context, and a comment evaluated {caught} function(s) again: {counts}"
    );
    Ok(())
}
