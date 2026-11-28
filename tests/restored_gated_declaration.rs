//! A comment edit makes no more function facts again for a cfg context that declares something beside an impl.
//!
//! A restored run flips a cfg to read what only that context has. A struct that only the `kani` context declares changes
//! the scope of the module the impl of `Area` is in, and what maps a node of a method to its impl asks the module for the
//! impls it declares: the facts of every method of every impl in the module go out of date for it, though none of them
//! reads the struct, and a comment cannot change what a function does.

mod support {
    pub mod base;
    pub mod executions;
}

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::Path;
use support::executions::Executions;
use tracing_subscriber::prelude::*;

/// Whether the module has a declaration that only the `kani` context has, beside the impl.
#[derive(Clone, Copy)]
enum Gated {
    /// A struct the method does not use.
    SomethingToCatch,
    /// Nothing is gated.
    NothingToSee,
}

fn library(gated: Gated) -> String {
    let declaration = match gated {
        Gated::SomethingToCatch => "#[cfg(kani)]\npub struct OnlyKani;\n",
        Gated::NothingToSee => "",
    };
    format!(
        "pub mod elsewhere;\npub struct Shape;\npub trait Area {{ fn area(&self) -> u8; }}\n\
         impl Area for Shape {{ fn area(&self) -> u8 {{ helper(1) }} }}\n\
         {declaration}pub fn helper(x: u8) -> u8 {{ x }}\n"
    )
}

/// A file of the crate that is not the one with the impl: the edit is a comment in it.
const ELSEWHERE: &str = "pub fn elsewhere() -> u8 { 2 }\n";

fn run(root: &Path, saved: &SavedState) -> Result<()> {
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    session.project(&CrateTarget::new("gated", root), &[root.join("src/lib.rs")]).into_diagnostic()?;
    Ok(())
}

/// The facts of functions that a restored run makes again after an edit that is only a comment, and the queries it executed.
fn made_again_after_a_comment(gated: Gated) -> Result<(usize, String)> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    let text = library(gated);
    std::fs::write(root.path().join("src/lib.rs"), &text).into_diagnostic()?;
    std::fs::write(root.path().join("src/elsewhere.rs"), ELSEWHERE).into_diagnostic()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = support::base::state_with_the_shared_base(&state.path().join("analysis-state"));
    run(root.path(), &saved)?;
    std::fs::write(root.path().join("src/elsewhere.rs"), format!("{ELSEWHERE}// only a comment\n")).into_diagnostic()?;
    let executions = Executions::default();
    let subscriber = tracing_subscriber::registry().with(executions.clone()).with(cordial::tracing_fmt_layer());
    tracing::subscriber::with_default(subscriber, || run(root.path(), &saved))?;
    let counts = executions.take();
    let made = counts.iter().filter(|(name, _)| name.ends_with("direct_facts")).map(|(_, count)| *count).sum();
    Ok((made, format!("{counts:#?}")))
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_declaration_of_a_context_beside_an_impl_makes_the_facts_of_no_function_again() -> Result<()> {
    cordial::init_tracing();
    // The functions of the file that was edited have their facts made again whatever is gated: the syntax tree they read
    // is not what it was. What gating adds to that is what a context's declaration costs a function it has nothing to do
    // with, in another file.
    let (quiet, _) = made_again_after_a_comment(Gated::NothingToSee)?;
    let (caught, counts) = made_again_after_a_comment(Gated::SomethingToCatch)?;
    assert_eq!(
        caught, quiet,
        "a struct is declared only in the kani context: a comment made the facts of {caught} function(s) again, and of {quiet} when nothing is gated: {counts}"
    );
    Ok(())
}
