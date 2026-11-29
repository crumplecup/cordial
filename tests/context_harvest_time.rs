//! Where the time of reading a context goes is said by the run, by what was done and not only by the region that did it. The harvest of a
//! flipped context took 26.8 s and reading its leaves 34 s in an incremental run of cordial, each one region with the per-function work
//! (finding the definition, asking for the evidence, comparing it with the ordinary build's, writing the graph) interleaved inside.

use cordial::{
    CfgPlanning, CrateTarget, MetricsLayer, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase, StoreLayout,
    metrics_filter,
};
use miette::{IntoDiagnostic, Result};
use tracing_subscriber::{Layer, layer::SubscriberExt};

const LIBRARY: &str = "\
pub fn ordinary() {}

#[cfg(kani)]
pub fn harness() { ordinary(); }
";

#[test]
fn the_time_of_harvesting_a_context_is_said_by_what_was_done() -> Result<()> {
    cordial::init_tracing();
    let subscriber = tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(root.path().join("Cargo.toml"), "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
        .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        let options = SemanticCargoOptions::default()
            .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
            .with_cfg_planning(CfgPlanning::Explicit);
        let mut session = SourceDatabase::load_saved(root.path(), &options, Some(SavedState::clone(&saved))).into_diagnostic()?;
        session.project(&CrateTarget::new("gated", root.path()), &[root.path().join("src/lib.rs")]).into_diagnostic()?;
        Ok(())
    })?;
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    for part in ["parse", "to_def", "evidence", "compare", "graph", "calls"] {
        let key = format!("semantic.contexts.{part}_micros");
        assert!(metrics.values().contains_key(&key), "the harvest says how long its {part} took: {:?}", metrics.values().keys().filter(|k| k.starts_with("semantic.contexts")).collect::<Vec<_>>());
    }
    Ok(())
}

/// A package with a test binary that calls into it, so that the leaf pass has a file to read in each context.
fn with_a_test_binary() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    for directory in ["src", "tests"] {
        std::fs::create_dir_all(root.path().join(directory)).into_diagnostic()?;
    }
    std::fs::write(root.path().join("Cargo.toml"), "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
        .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    std::fs::write(
        root.path().join("tests/integration.rs"),
        "#[test]\nfn uses_the_library() { gated::ordinary(); }\n#[cfg(kani)]\n#[test]\nfn only_kani() { gated::harness(); }\n",
    )
    .into_diagnostic()?;
    Ok(root)
}

#[test]
fn the_time_of_reading_the_leaves_of_a_context_is_said_by_what_was_done() -> Result<()> {
    cordial::init_tracing();
    let subscriber = tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    let root = with_a_test_binary()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        let options = SemanticCargoOptions::default()
            .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
            .with_cfg_planning(CfgPlanning::Explicit);
        let mut session = SourceDatabase::load_saved(root.path(), &options, Some(SavedState::clone(&saved))).into_diagnostic()?;
        session.project(&CrateTarget::new("gated", root.path()), &[root.path().join("src/lib.rs")]).into_diagnostic()?;
        Ok(())
    })?;
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    assert!(
        metrics.values().keys().any(|key| key.starts_with("semantic.leaves.")),
        "not vacuous: the leaf pass ran: {:?}",
        metrics.values().keys().filter(|key| key.starts_with("semantic.")).collect::<Vec<_>>()
    );
    for part in ["definitions", "prime", "facts"] {
        let key = format!("semantic.leaves.{part}_micros");
        assert!(metrics.values().contains_key(&key), "reading the leaves says how long its {part} took");
    }
    Ok(())
}

/// The incremental run verified 141 million edges, 73.7 million of them in reading the leaves, and the record said which region and not
/// which memos: verifying is what a flip costs, and the kind of query it walks is what says what to cut.
#[test]
fn what_a_region_verified_is_said_by_the_kind_of_query() -> Result<()> {
    cordial::init_tracing();
    let root = with_a_test_binary()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let run = |saved: &SavedState| -> Result<()> {
        let mut session = SourceDatabase::load_saved(root.path(), &options, Some(SavedState::clone(saved))).into_diagnostic()?;
        session.project(&CrateTarget::new("gated", root.path()), &[root.path().join("src/lib.rs")]).into_diagnostic()?;
        Ok(())
    };
    run(&saved)?;
    // A write the second run makes, so that what it restored has to be verified.
    std::fs::write(root.path().join("src/lib.rs"), format!("{LIBRARY}\npub const CHANGED: u32 = 1;\n")).into_diagnostic()?;
    let subscriber = tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || run(&saved))?;
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let kinds: Vec<&String> = metrics.values().keys().filter(|key| key.starts_with("segment_verified.")).collect();
    assert!(
        kinds.iter().any(|key| key.ends_with(".edges")) && kinds.iter().any(|key| key.ends_with(".memos")),
        "the memos and edges a region verified are kept by query: {kinds:?}"
    );
    Ok(())
}
