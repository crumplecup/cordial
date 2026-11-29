//! What a restored run verifies after an edit does not grow with the files the edit cannot reach.
//!
//! A restored run of cordial on itself verified 1.0 million memos (34 million edges) in the load and the evidence, after one file was edited,
//! to find that the edit reached a few. The measure is the growth: the same crate with more files, one of them edited, and how many more
//! memos the restored run verifies for each file that holds nothing the edit reaches.

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SourceDatabase};
use miette::{IntoDiagnostic, Result};

/// A crate of `files` files of two functions each that read no cfg and call one another.
fn workspace(files: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(root.path().join("Cargo.toml"), "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
        .into_diagnostic()?;
    let mut library = String::new();
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        std::fs::write(root.path().join(format!("src/m{file}.rs")), format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"))
            .into_diagnostic()?;
    }
    std::fs::write(root.path().join("src/lib.rs"), library).into_diagnostic()?;
    Ok(root)
}

fn run(root: &std::path::Path, files: usize, saved: &SavedState) -> Result<u64> {
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let mut paths = vec![root.join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.join(format!("src/m{file}.rs"))));
    let before = salsa::deep_verifications().0;
    let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    session.project(&CrateTarget::new("gated", root), &paths).into_diagnostic()?;
    Ok(salsa::deep_verifications().0 - before)
}

/// How many memos a restored run verifies after one file of a crate of `files` files was edited.
fn verified_after_an_edit(files: usize) -> Result<u64> {
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    run(root.path(), files, &saved)?;
    std::fs::write(root.path().join("src/m0.rs"), "pub fn f0() { let _edited = 1; }\npub fn g0() { f0(); }\n").into_diagnostic()?;
    run(root.path(), files, &saved)
}

#[test]
fn what_a_restored_run_verifies_after_an_edit_does_not_grow_with_the_files_it_cannot_reach() -> Result<()> {
    cordial::init_tracing();
    let (few, many) = (5, 45);
    let (at_few, at_many) = (verified_after_an_edit(few)?, verified_after_an_edit(many)?);
    let per_file = at_many.saturating_sub(at_few) as f64 / (many - few) as f64;
    assert!(
        per_file <= 2.0,
        "a restored run verified {at_few} memos over {few} files and {at_many} over {many}: {per_file:.1} more for each file the edit cannot reach"
    );
    Ok(())
}
