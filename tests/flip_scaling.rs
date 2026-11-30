//! What a flip verifies does not grow with what it cannot reach.
//!
//! Every flip of an incremental run of cordial made salsa verify about half a million memos, most of the persisted world, to find that a
//! cfg it wrote reached a few of them. The measure is the growth: the same workspace with more files that no flipped atom reaches, and how many
//! more memos the flip verifies for each.

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};

/// A crate with one function that only `kani` has, and beside it, in the workspace and not used by it, a crate of `files` files of two
/// functions each that read no cfg and call one another: what the flip cannot reach.
fn workspace(files: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: String| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\nmembers=['other']\n".to_owned())?;
    write("src/lib.rs", "#[cfg(kani)]\npub fn harness() {}\npub fn ordinary() {}\n".to_owned())?;
    write("other/Cargo.toml", "[package]\nname='other'\nversion='0.1.0'\nedition='2024'\n".to_owned())?;
    let mut library = String::new();
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        write(&format!("other/src/m{file}.rs"), format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"))?;
    }
    write("other/src/lib.rs", library)?;
    Ok(root)
}

/// How many memos salsa verified in a run that flips `kani` over a workspace of `files` files, and of which kinds of query.
fn verified_by_a_flip(files: usize) -> Result<(u64, std::collections::BTreeMap<&'static str, u64>)> {
    // As a run is: the flips are not certified, and what is verified is what verification walks.
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved: SavedState = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root.path(), &options, Some(saved)).into_diagnostic()?;
    let paths = vec![root.path().join("src/lib.rs")];
    let before = (salsa::deep_verifications().0, salsa::deep_verifications_by_ingredient());
    session.project(&CrateTarget::new("gated", root.path()), &paths).into_diagnostic()?;
    let by_kind = salsa::deep_verifications_by_ingredient()
        .into_iter()
        .map(|(name, (memos, _))| (name, memos.saturating_sub(before.1.get(name).map_or(0, |(memos, _)| *memos))))
        .filter(|(_, memos)| *memos > 0)
        .collect();
    Ok((salsa::deep_verifications().0 - before.0, by_kind))
}

#[test]
fn what_a_flip_verifies_does_not_grow_with_the_files_it_cannot_reach() -> Result<()> {
    cordial::init_tracing();
    let (few, many) = (5, 45);
    let ((at_few, kinds_few), (at_many, kinds_many)) = (verified_by_a_flip(few)?, verified_by_a_flip(many)?);
    let per_file = (at_many.saturating_sub(at_few)) as f64 / (many - few) as f64;
    // What grows, by kind of query, for each file.
    let mut growth: Vec<(&str, f64)> = kinds_many
        .iter()
        .map(|(name, memos)| (*name, memos.saturating_sub(kinds_few.get(name).copied().unwrap_or(0)) as f64 / (many - few) as f64))
        .filter(|(_, more)| *more >= 0.5)
        .collect();
    growth.sort_by(|a, b| b.1.total_cmp(&a.1));
    assert!(
        per_file <= 2.0,
        "a flip verified {at_few} memos over {few} files and {at_many} over {many}: {per_file:.1} more for each file that holds nothing it reaches; by kind, for each file: {growth:?}"
    );
    Ok(())
}
