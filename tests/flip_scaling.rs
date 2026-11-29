//! What a flip verifies does not grow with what it cannot reach.
//!
//! Every flip of an incremental run of cordial made salsa verify about half a million memos, most of the persisted world, to find that a
//! cfg it wrote reached a few of them. The measure is the growth: the same workspace with more files that no flipped atom reaches, and how many
//! more memos the flip verifies for each.

use cordial::{
    CfgPlanning, CrateTarget, MetricsLayer, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase, StoreLayout,
    metrics_filter,
};
use tracing_subscriber::{Layer, layer::SubscriberExt};
use miette::{IntoDiagnostic, Result};

thread_local! {
    static CERTIFY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// A crate of `files` files of two functions each that read no cfg and call one another, and one function that only `kani` has.
fn workspace(files: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(root.path().join("Cargo.toml"), "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
        .into_diagnostic()?;
    let mut library = String::from("#[cfg(kani)]\npub fn harness() {}\n");
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        std::fs::write(
            root.path().join(format!("src/m{file}.rs")),
            format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"),
        )
        .into_diagnostic()?;
    }
    std::fs::write(root.path().join("src/lib.rs"), library).into_diagnostic()?;
    Ok(root)
}

/// How many memos salsa verified in a run that flips `kani` over a workspace of `files` files.
fn verified_by_a_flip(files: usize) -> Result<(u64, std::collections::BTreeMap<&'static str, u64>)> {
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved: SavedState = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root.path(), &options, Some(saved)).into_diagnostic()?;
    let mut paths = vec![root.path().join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    let before = (salsa::deep_verifications().0, salsa::deep_verifications_by_ingredient());
    let subscriber = tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || session.project(&CrateTarget::new("gated", root.path()), &paths))
        .into_diagnostic()?;
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let certify: Vec<(String, u64)> = metrics
        .values()
        .iter()
        .filter(|(name, _)| name.starts_with("semantic.contexts.certif") || name.starts_with("salsa"))
        .map(|(name, value)| (name.clone(), *value))
        .collect();
    CERTIFY.with(|seen| *seen.borrow_mut() = format!("{certify:?}"));
    // Each call of the pass says what it did on its own, and what it left, by query and what kept it.
    let value = |name: &str| metrics.values().get(name).copied().unwrap_or(0);
    assert!(value("semantic.contexts.flip.certified_memos") > 0, "the pass after the flip says what it certified: {certify:?}");
    assert!(value("semantic.contexts.ordinary_back.certified_memos") > 0, "and so does the pass when the ordinary cfg is back: {certify:?}");
    assert!(
        metrics.values().keys().any(|name| name.starts_with("certify_left.flip_") && name.ends_with(".memos")),
        "and what the first left, and why: {:?}",
        metrics.values().keys().filter(|name| name.contains("certif")).collect::<Vec<_>>()
    );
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
        "a flip verified {at_few} memos over {few} files and {at_many} over {many}: {per_file:.1} more for each file that holds nothing it reaches; by kind, for each file: {growth:?}; what certification did in the last: {}",
        CERTIFY.with(|seen| seen.borrow().clone())
    );
    Ok(())
}
