//! What a context re-reads after an edit, when it reaches every file.
//!
//! Amenable puts `#[cfg_attr(not(kani), tracing::instrument)]` on thousands of functions, so the context that turns `kani` on reaches nearly every file, as it must: what is
//! instrumented there is not what is instrumented in the ordinary build. An incremental run after an edit to one file executed 559,000 queries in that context, for files the edit
//! could not have touched. The measure is the growth: the same edit with more files that the context reaches and the edit does not, and how many more queries the context ran.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::PathBuf;

/// A crate of `files` files, each with a function that `kani` makes not instrumented, one that calls it, and a type that `kani` makes not derive anything.
fn workspace(files: usize, derived: bool, attribute: &str) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: &str| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")?;
    let mut library = String::from("#[cfg(kani)]\npub fn harness() {}\n");
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        write(
            &format!("src/m{file}.rs"),
            &format!(
                "{attribute}\npub fn f{file}() -> u32 {{ g{file}() }}\n{attribute}\npub fn g{file}() -> u32 {{ {file} }}\n\
                 {}",
                if derived { format!("#[cfg_attr(not(kani), derive(Clone, Debug, PartialEq))]\npub struct S{file}(pub u32);\npub fn copies{file}(s: &S{file}) -> bool {{ s == s }}\n") } else { String::new() }
            ),
        )?;
    }
    write("src/lib.rs", &library)?;
    Ok(root)
}

/// What the context ran in a run after an edit of `src/m0.rs`, over `files` files: the queries it executed, and the files it read.
fn ran_after_an_edit(files: usize, derived: bool) -> Result<(u64, u64, u64, std::collections::BTreeMap<String, u64>)> {
    cordial::init_tracing();
    let root = workspace(files, derived, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut paths: Vec<PathBuf> = vec![root.path().join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    // The queries a run executes are counted by the layer that reads Salsa's events: a run without it says it executed none.
    let run = || -> Result<()> {
        use tracing_subscriber::{Layer, layer::SubscriberExt};
        let counting = tracing_subscriber::registry()
            .with(cordial::LiveLayer.with_filter(cordial::live_filter()))
            .with(cordial::MetricsLayer.with_filter(cordial::metrics_filter_with(false)))
            .with(cordial::tracing_fmt_layer());
        tracing::subscriber::with_default(counting, || {
            SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
                .into_diagnostic()?
                .project(&CrateTarget::new("host", root.path()), &paths)
                .into_diagnostic()
                .map(|_| ())
        })
    };
    run()?;
    let mut text = std::fs::read_to_string(root.path().join("src/m0.rs")).into_diagnostic()?;
    text.push_str("\npub const EDIT: u32 = 1;\n");
    std::fs::write(root.path().join("src/m0.rs"), text).into_diagnostic()?;
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let before = cordial::read_run_metrics(&store).contexts().len();
    let counted = cordial::LiveStatus::global().run_counts();
    run()?;
    let ran: std::collections::BTreeMap<String, u64> = cordial::LiveStatus::global().ran_since(&counted, usize::MAX).into_iter().collect();
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let mut causes: Vec<(String, u64)> = metrics.values().iter().filter(|(name, _)| name.starts_with("stale.") && name.ends_with(".memos") && name.contains("contexts")).map(|(name, count)| (name.clone(), *count)).collect();
    causes.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    tracing::info!(target: "cordial::specimen", files, derived, causes = ?causes.iter().take(30).collect::<Vec<_>>(), "what made memos out of date in the context");
    let rows: Vec<_> = cordial::read_run_metrics(&store).contexts().iter().skip(before).cloned().collect();
    assert_eq!(rows.len(), 1, "the one context is analysed once: {rows:?}");
    let row = &rows[0];
    tracing::info!(target: "cordial::specimen", files, ?row, "what the context did after the edit");
    Ok((*row.executed(), *row.verified_memos(), *row.files_read(), ran))
}

/// What `growth` found: executions over the small crate, over the large one, and the queries that ran more.
type Growth = (u64, u64, Vec<(i64, String)>);

/// What a run after an edit to one file executes more of over 36 files than over 12, for a crate of the shape.
fn growth(derived: bool) -> Result<Growth> {
    let (small, _, _, small_ran) = ran_after_an_edit(12, derived)?;
    let (large, _, _, large_ran) = ran_after_an_edit(36, derived)?;
    let mut grew: Vec<(i64, String)> = large_ran.iter().map(|(name, count)| (*count as i64 - small_ran.get(name).copied().unwrap_or(0) as i64, name.clone())).filter(|(by, _)| *by > 0).collect();
    grew.sort_by_key(|(by, _)| std::cmp::Reverse(*by));
    tracing::info!(target: "cordial::specimen", derived, small, large, grew = ?grew.iter().take(12).collect::<Vec<_>>(), "what the context ran over 12 files and over 36, and which queries ran more");
    Ok((small, large, grew))
}

/// `#[cfg_attr(not(kani), tracing::instrument)]`, the shape of most of amenable: what an attribute that nothing calls adds or takes away is no reason to run the signature, the
/// bodies or the inference of a function that the edit did not reach.
#[test]
fn an_attribute_that_nothing_calls_makes_a_context_run_nothing_again_in_files_the_edit_did_not_reach() -> Result<()> {
    let (small, large, grew) = growth(false)?;
    // What runs again for each file that has the attribute is what reads the atom: its item tree, the flags of its attributes and the declarations of its module. Not the
    // signature, the predicates, the environment, the body and the inference of each function in it, which was 26 queries for each file.
    assert!(large <= small + (36 - 12) * 8, "the queries the context executes grow by more than the readers of the atom for each file the edit cannot reach: {small} over 12 files, {large} over 36: {grew:?}");
    Ok(())
}
