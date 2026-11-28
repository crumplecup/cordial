//! A restored run decodes the data of the modules it reads, and not of every module the state holds.
//!
//! A saved state holds every module of every crate the database knew, and the sysroot alone has thousands. An edit that
//! is a comment makes the map of the one crate that has the file again; what it does not read stays as it was saved.

use cordial::testing::module_data_decoded;
use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::Path;

/// What is done with the restored state.
#[derive(Clone, Copy)]
enum Restored {
    /// Every module is asked for: the data of all of them has to be decoded.
    SomethingToCatch,
    /// A comment is edited and the crate analysed again.
    NothingToSee,
}

fn run(root: &Path, saved: &SavedState) -> Result<()> {
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    session.project(&CrateTarget::new("lazy", root), &[root.join("src/lib.rs")]).into_diagnostic()?;
    Ok(())
}

/// The modules whose data was decoded by a run that restored the state a first run saved.
fn decoded_by_a_restored_run(what: Restored) -> Result<u64> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='lazy'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    let text = "pub mod inner;\npub fn a() -> u8 { inner::b() }\n";
    std::fs::write(root.path().join("src/lib.rs"), text).into_diagnostic()?;
    std::fs::write(root.path().join("src/inner.rs"), "pub fn b() -> u8 { 1 }\n").into_diagnostic()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    run(root.path(), &saved)?;
    let before = module_data_decoded();
    match what {
        Restored::NothingToSee => {
            std::fs::write(root.path().join("src/inner.rs"), "pub fn b() -> u8 { 1 }\n// only a comment\n")
                .into_diagnostic()?;
            run(root.path(), &saved)?;
        }
        Restored::SomethingToCatch => {
            let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
            let session = SourceDatabase::load_saved(root.path(), &options, Some(saved.clone())).into_diagnostic()?;
            session.modules_of_every_crate();
        }
    }
    Ok(module_data_decoded() - before)
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_restored_run_decodes_the_data_of_the_modules_it_reads_and_no_more() -> Result<()> {
    cordial::init_tracing();
    let everything = decoded_by_a_restored_run(Restored::SomethingToCatch)?;
    let comment = decoded_by_a_restored_run(Restored::NothingToSee)?;
    // The state is saved from the ordinary build, so what runs after it (the inventories, which read what the contexts found)
    // is made again by a restored run, and reads the data of the modules it asks about: more than the comment's own crate, and
    // still well under the half that the state holds.
    assert!(
        comment * 2 < everything,
        "a comment decoded the data of {comment} module(s) of the {everything} the state holds"
    );
    Ok(())
}
