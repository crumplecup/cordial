//! What each kind of change to a package runs again, of what is made of its functions.
//!
//! A change to one place that runs again what is made of every function of the package is a run that does the first run's work: a reference
//! to the manifest, to a file's place or to the set of packages that every function's facts depend on is all it takes. Each kind of change is a
//! package of `FILES` files of two functions, saved, and then changed, and what it ran of what is made of a function is counted beside a run that
//! changed nothing.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::{Path, PathBuf};

const FILES: usize = 24;
/// The sizes a change is made at, to tell what it costs by the functions it is about from what it costs by the functions there are.
const SMALL: usize = 12;
const LARGE: usize = 36;

/// What is made of a function: its facts, the lookup of its definition, its signature, its evidence.
const HEAVY: [&str; 7] = ["direct_facts", "resolved", "function_evidence", "persisted_evidence", "fn_sig_for_fn", "trait_environment_query", "FunctionSignature::of_"];

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
    std::fs::write(path, text).into_diagnostic()
}

fn workspace(files: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    write(root.path(), "Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")?;
    let mut library = String::new();
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        write(root.path(), &format!("src/m{file}.rs"), &format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"))?;
    }
    write(root.path(), "src/lib.rs", &library)?;
    write(root.path(), "tests/first.rs", "#[test]\nfn it_works() {}\n")?;
    Ok(root)
}

fn paths(root: &Path, files: usize) -> Vec<PathBuf> {
    let mut paths = vec![root.join("src/lib.rs"), root.join("tests/first.rs")];
    paths.extend((0..files).map(|file| root.join(format!("src/m{file}.rs"))));
    // The files a change moved are not where they were.
    paths.retain(|path| path.exists());
    paths
}

/// How many times each query ran in a run of the project, from the live status the command line keeps.
fn ran_in(root: &Path, options: &SemanticCargoOptions, saved: &cordial::SavedState, paths: &[PathBuf]) -> Result<std::collections::BTreeMap<String, u64>> {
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

fn heavy(ran: &std::collections::BTreeMap<String, u64>) -> u64 {
    HEAVY.iter().map(|name| ran.get(*name).copied().unwrap_or(0)).sum()
}

/// What a run did of what is made of a function after a change, and beside it what a run that changed nothing did.
struct Ran {
    nothing: u64,
    changed: u64,
    /// For each of the queries that are named: how many times a run that changed nothing ran it, and how many the run after the change.
    by_query: Vec<(&'static str, u64, u64)>,
    /// What else ran, most first.
    more: String,
}

/// What `change` makes a run do of what is made of a function, beside what a run that changes nothing does.
fn after(files: usize, change: impl Fn(&Path) -> Result<()>) -> Result<Ran> {
    cordial::init_tracing();
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    ran_in(root.path(), &options, &saved, &paths(root.path(), files))?;
    let nothing = ran_in(root.path(), &options, &saved, &paths(root.path(), files))?;
    change(root.path())?;
    let changed = ran_in(root.path(), &options, &saved, &paths(root.path(), files))?;
    let by_query = HEAVY.iter().map(|name| (*name, nothing.get(*name).copied().unwrap_or(0), changed.get(*name).copied().unwrap_or(0))).collect();
    // What else ran, beside the queries that are named: the ones that ran most more than in a run that changed nothing.
    let mut more: Vec<(String, u64)> = changed
        .iter()
        .map(|(name, count)| (name.clone(), count.saturating_sub(nothing.get(name).copied().unwrap_or(0))))
        .filter(|(_, count)| *count > 0)
        .collect();
    more.sort_by_key(|(name, count)| (std::cmp::Reverse(*count), name.clone()));
    let more = more.iter().take(24).map(|(name, count)| format!("{name}={count}")).collect::<Vec<_>>().join(" ");
    Ok(Ran { nothing: heavy(&nothing), changed: heavy(&changed), by_query, more })
}

/// The most a change may make a run do of what is made of a function, beyond what a run that changes nothing does: about the functions the change is
/// about, and none of those of the other files.
fn within(name: &str, change: impl Fn(&Path) -> Result<()>, at_most: u64) -> Result<()> {
    let Ran { nothing, changed, by_query, more } = after(FILES, change)?;
    tracing::info!(target: "cordial::specimen", name, nothing, changed, "what is made of a function, run by a run that changed nothing and by one that made this change");
    assert!(
        changed <= nothing + at_most,
        "{name}: a run that changed nothing ran what is made of a function {nothing} times and one that made this change {changed} times, of {} functions: {by_query:?}; what ran more: {more}",
        2 * FILES
    );
    Ok(())
}

#[test]
fn a_dependency_added_to_the_manifest_that_nothing_uses_runs_nothing_again() -> Result<()> {
    within(
        "dependency added",
        |root| {
            write(root, "dep/Cargo.toml", "[package]\nname='unused'\nversion='0.1.0'\nedition='2024'\n")?;
            write(root, "dep/src/lib.rs", "pub fn nothing() {}\n")?;
            write(root, "Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nunused = { path = 'dep' }\n")
        },
        // What is made of the one function of the new crate.
        HEAVY.len() as u64,
    )
}

#[test]
fn a_feature_added_to_the_manifest_that_nothing_reads_runs_nothing_again() -> Result<()> {
    within(
        "feature added",
        |root| write(root, "Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[features]\nextra = []\n"),
        0,
    )
}

#[test]
fn a_package_added_to_the_workspace_runs_nothing_again_of_the_others() -> Result<()> {
    within(
        "package added",
        |root| {
            write(root, "other/Cargo.toml", "[package]\nname='other'\nversion='0.1.0'\nedition='2024'\n")?;
            write(root, "other/src/lib.rs", "pub fn alone() {}\n")?;
            write(root, "Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\nmembers = ['other']\n")
        },
        // What is made of the one function of the new package.
        HEAVY.len() as u64,
    )
}

/// What a change makes a run do of what is made of a function, at two sizes of the package: it is about the functions of the file it is made to, and
/// the same of a package three times as large.
fn does_not_grow_with_the_package(name: &str, change: impl Fn(&Path) -> Result<()> + Copy) -> Result<()> {
    let extra = |files: usize| -> Result<u64> {
        let Ran { nothing, changed, by_query, more } = after(files, change)?;
        tracing::info!(target: "cordial::specimen", name, files, nothing, changed, ?by_query, more, "what a change ran of what is made of a function");
        Ok(changed.saturating_sub(nothing))
    };
    let (small, large) = (extra(SMALL)?, extra(LARGE)?);
    assert!(small > 0, "{name}: a change that moves a file runs something again, or it is not what it was said to be");
    assert!(
        large <= small + 2,
        "{name}: it ran {small} more of what is made of a function in a package of {SMALL} files and {large} more in one of {LARGE}: what it runs is a part of every file"
    );
    Ok(())
}

#[test]
fn a_file_moved_runs_again_what_is_made_of_its_functions_and_not_of_the_others() -> Result<()> {
    does_not_grow_with_the_package("file moved", |root| {
        std::fs::create_dir_all(root.join("src/moved")).into_diagnostic()?;
        std::fs::rename(root.join("src/m3.rs"), root.join("src/moved/m3.rs")).into_diagnostic()?;
        let library = std::fs::read_to_string(root.join("src/lib.rs")).into_diagnostic()?;
        write(root, "src/lib.rs", &library.replace("pub mod m3;", "#[path = \"moved/m3.rs\"]\npub mod m3;"))
    })
}

#[test]
fn a_file_renamed_runs_again_what_is_made_of_its_functions_and_not_of_the_others() -> Result<()> {
    does_not_grow_with_the_package("file renamed", |root| {
        std::fs::rename(root.join("src/m3.rs"), root.join("src/renamed.rs")).into_diagnostic()?;
        let library = std::fs::read_to_string(root.join("src/lib.rs")).into_diagnostic()?;
        write(root, "src/lib.rs", &library.replace("pub mod m3;", "pub mod renamed;"))
    })
}
