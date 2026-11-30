//! Adding a crate to a package runs again what is about the new crate, and not what is made of every other file of the package.
//!
//! The crates of a package are one source root, and what asked which crates a file is in depended on the list of all of them: with 359
//! integration tests a new `tests/x.rs` is a 360th crate, the list is not what it was, and everything that asked about any file of the package
//! (the facts of every function in it) was asked again. A restored run after adding a test file ran again what a project's first run ran:
//! 921 persisted queries for 24 files, where a run that changed nothing ran 26.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SourceDatabase};
use miette::{IntoDiagnostic, Result};

const FILES: usize = 24;

fn workspace() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: String| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n".to_owned())?;
    let mut library = String::new();
    for file in 0..FILES {
        library.push_str(&format!("pub mod m{file};\n"));
        write(&format!("src/m{file}.rs"), format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"))?;
    }
    write("src/lib.rs", library)?;
    write("tests/first.rs", "#[test]\nfn it_works() {}\n".to_owned())?;
    Ok(root)
}

fn paths(root: &std::path::Path, extra: bool) -> Vec<std::path::PathBuf> {
    let mut paths = vec![root.join("src/lib.rs"), root.join("tests/first.rs")];
    paths.extend((0..FILES).map(|file| root.join(format!("src/m{file}.rs"))));
    if extra {
        paths.push(root.join("tests/second.rs"));
    }
    paths
}

/// How many times each query ran in a run of the project, from the live status the command line keeps.
fn ran_in(
    root: &std::path::Path,
    options: &SemanticCargoOptions,
    saved: &cordial::SavedState,
    paths: &[std::path::PathBuf],
) -> Result<std::collections::BTreeMap<String, u64>> {
    use tracing_subscriber::{Layer, layer::SubscriberExt};
    // The command line's own counting layer beside the log, kept for the run and nothing else.
    let counting = tracing_subscriber::registry().with(cordial::LiveLayer.with_filter(cordial::live_filter())).with(cordial::tracing_fmt_layer());
    let before = cordial::LiveStatus::global().run_counts();
    tracing::subscriber::with_default(counting, || {
        SourceDatabase::load_saved(root, options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root), paths)
            .into_diagnostic()
    })?;
    Ok(cordial::LiveStatus::global().ran_since(&before, usize::MAX).into_iter().collect())
}

#[test]
fn a_new_test_target_does_not_run_again_what_is_made_of_the_other_files() -> Result<()> {
    cordial::init_tracing();
    let root = workspace()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    ran_in(root.path(), &options, &saved, &paths(root.path(), false))?;
    // A run that changes nothing, then one that adds a test target.
    let nothing = ran_in(root.path(), &options, &saved, &paths(root.path(), false))?;
    std::fs::write(root.path().join("tests/second.rs"), "#[test]\nfn it_also_works() {}\n").into_diagnostic()?;
    let added = ran_in(root.path(), &options, &saved, &paths(root.path(), true))?;
    // What is made of a function (its facts, the lookup of its definition, its signature) is run again for every function of the package when the
    // list of the crates that hold its file is what it asked of: a few for the new test function is all there is to run. Each file's own
    // answer about its crates (a handful of cheap queries) is asked again once, and is where the change stops.
    let heavy = ["direct_facts", "resolved", "function_evidence", "persisted_evidence", "fn_sig_for_fn", "trait_environment_query", "FunctionSignature::of_"];
    let count = |ran: &std::collections::BTreeMap<String, u64>| heavy.iter().map(|name| ran.get(*name).copied().unwrap_or(0)).sum::<u64>();
    let (before, after) = (count(&nothing), count(&added));
    tracing::info!(target: "cordial::specimen", before, after, "what is made of a function, run by a run that changed nothing and by one that added a test target");
    assert!(
        after <= before + 2 * heavy.len() as u64,
        "a run that changed nothing ran what is made of a function {before} times and one that added a test target {after} times, of {} functions: {:?}",
        2 * FILES,
        heavy.iter().map(|name| (*name, nothing.get(*name).copied().unwrap_or(0), added.get(*name).copied().unwrap_or(0))).collect::<Vec<_>>()
    );
    Ok(())
}
