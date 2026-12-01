//! What an edit to one file runs again does not grow with the files it has nothing to do with.
//!
//! An incremental run of cordial on itself, after one constant was added to one file, executed 1,665,136 queries: 18,832 of the facts of a function, 198,292 macro
//! expansions, 38,197 item trees. A constant that nothing reads changes one item tree and the names of one module, and what that runs again is the
//! readers of that module, not the package. The measure is the growth: the same edit with more files that no gate reaches and nothing reads, and how many more
//! queries of each kind run for each.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The atoms that a function of the crate is gated by, and that a context of the run turns on each: a run with several contexts, as cordial's is.
const ATOMS: [&str; 4] = ["kani", "loom", "shuttle", "miri_like"];

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
    std::fs::write(path, text).into_diagnostic()
}

/// A crate with a function only `kani` has, and one of `files` files of two functions that read no cfg, call one another, and use a macro and a derive.
fn workspace(files: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    write(root.path(), "Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[features]\ndefault=['allows']\nallows=[]\n")?;
    let mut library = String::from("pub fn ordinary() {}\n");
    // A module the first context does not have: the list of the modules of a file is the same under every cfg, and under that context this one is not in the map.
    library.push_str("#[cfg(not(kani))]\npub mod ordinary_only;\n");
    write(root.path(), "src/ordinary_only.rs", "#[derive(Debug, Clone)]\npub struct OrdinaryOnly(pub u32);\npub fn only_when_ordinary() -> u32 { 1 }\n")?;
    // A module a feature gates, which one context has not: what is saved of it is verified in a state that does not have it.
    library.push_str("#[cfg(feature = \"allows\")]\npub mod allows;\n");
    write(root.path(), "src/allows.rs", "#[derive(Clone)]\npub struct Allowed(pub u32);\npub fn allowed() -> u32 { 2 }\n")?;
    for atom in ATOMS {
        library.push_str(&format!("#[cfg({atom})]\npub fn gated_by_{atom}() {{}}\n"));
    }
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        write(
            root.path(),
            &format!("src/m{file}.rs"),
            &format!(
                "macro_rules! twice {{ ($e:expr) => {{ $e + $e }}; }}\n#[derive(Debug, Clone, PartialEq)]\npub struct S{file}(pub u32);\npub fn f{file}() -> u32 {{ twice!({file}) }}\npub fn g{file}() -> u32 {{ f{file}() + 1 }}\n"
            ),
        )?;
    }
    write(root.path(), "src/lib.rs", &library)?;
    // A file that three test targets include, as cordial's tests include their support files: it is in four crates, and which is the first of them is
    // something every function in it asks.
    write(root.path(), "src/shared.rs", "pub fn shared_helper() -> u32 { 3 }\npub fn shared_user() -> u32 { shared_helper() + 1 }\n")?;
    for target in 0..3 {
        write(root.path(), &format!("tests/t{target}.rs"), "#[path = \"../src/shared.rs\"]\nmod shared;\n#[test]\nfn it_works() { let _ = shared::shared_user(); }\n")?;
    }
    Ok(root)
}

fn paths(root: &Path, files: usize) -> Vec<PathBuf> {
    let mut paths = vec![root.join("src/lib.rs")];
    paths.push(root.join("src/ordinary_only.rs"));
    paths.extend((0..3).map(|target| root.join(format!("tests/t{target}.rs"))));
    paths.push(root.join("src/shared.rs"));
    paths.push(root.join("src/allows.rs"));
    paths.extend((0..files).map(|file| root.join(format!("src/m{file}.rs"))));
    paths
}

/// How many times each query ran in a run of the project.
fn ran_in(root: &Path, options: &SemanticCargoOptions, saved: &cordial::SavedState, paths: &[PathBuf]) -> Result<BTreeMap<String, u64>> {
    use tracing_subscriber::{Layer, layer::SubscriberExt};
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

/// What a run after a constant was added to the root file ran, of each kind of query, over a package of `files` files.
fn ran_after_an_edit(files: usize, edited: &str) -> Result<(BTreeMap<String, u64>, BTreeMap<String, u64>)> {
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(
            ATOMS.iter().map(|atom| SemanticContextKey::enabling([*atom])).chain([SemanticContextKey::new(Vec::<String>::new(), ["feature=\"allows\""])]).collect(),
        )
        .with_cfg_planning(CfgPlanning::Explicit);
    let paths = paths(root.path(), files);
    ran_in(root.path(), &options, &saved, &paths)?;
    // A run that changes nothing, which does what any run of a saved state does.
    let nothing = ran_in(root.path(), &options, &saved, &paths)?;
    let mut text = std::fs::read_to_string(root.path().join(edited)).into_diagnostic()?;
    text.push_str("\npub const EDIT: u32 = 1;\n");
    std::fs::write(root.path().join(edited), text).into_diagnostic()?;
    Ok((nothing, ran_in(root.path(), &options, &saved, &paths)?))
}

fn grows_with_the_files(edited: &str) -> Result<()> {
    cordial::init_tracing();
    let (few, many) = (6, 30);
    // What the edit made a run do beyond what a run that changed nothing does, at each size.
    let extra = |(nothing, edit): (BTreeMap<String, u64>, BTreeMap<String, u64>)| -> BTreeMap<String, u64> {
        edit.into_iter().map(|(name, count)| { let more = count.saturating_sub(nothing.get(&name).copied().unwrap_or(0)); (name, more) }).collect()
    };
    let (at_few, at_many) = (extra(ran_after_an_edit(few, edited)?), extra(ran_after_an_edit(many, edited)?));
    let mut growth: Vec<(String, f64)> = at_many
        .iter()
        .map(|(name, count)| (name.clone(), count.saturating_sub(at_few.get(name).copied().unwrap_or(0)) as f64 / (many - few) as f64))
        .filter(|(_, more)| *more >= 0.5)
        // The check that a module's documentation still has the macro calls it had, which an edit to the file that declares the module makes once for
        // each module and which finds them as they were: it is what stops the edit there, and it reads the declaration and not the module's contents.
        .filter(|(name, more)| !(matches!(name.as_str(), "module_doc_macro_calls" | "AttrFlags::docs_") && *more <= 1.5))
        .collect();
    growth.sort_by(|a, b| b.1.total_cmp(&a.1));
    tracing::info!(target: "cordial::specimen", edited, ?growth, "what an edit ran again for each file the edit has nothing to do with");
    assert!(growth.is_empty(), "an edit to {edited} ran more of these for each file of {few} to {many} that it has nothing to do with: {growth:?}");
    Ok(())
}

#[test]
fn what_an_edit_to_a_leaf_file_runs_again_does_not_grow_with_the_files_nothing_in_it_reaches() -> Result<()> {
    grows_with_the_files("src/m0.rs")
}

#[test]
fn what_an_edit_to_the_root_file_runs_again_does_not_grow_with_the_files_nothing_in_it_reaches() -> Result<()> {
    grows_with_the_files("src/lib.rs")
}

/// A run says, for each region, which kinds of memo it found out of date and what changed under them: the question that a run which does more than it
/// should leaves, and which the executed queries do not answer.
#[test]
fn a_run_after_an_edit_says_what_made_its_memos_out_of_date() -> Result<()> {
    cordial::init_tracing();
    let root = workspace(4)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let paths = paths(root.path(), 4);
    let project = || -> Result<()> {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()?;
        Ok(())
    };
    project()?;
    let mut text = std::fs::read_to_string(root.path().join("src/m0.rs")).into_diagnostic()?;
    text.push_str("\npub const EDIT: u32 = 1;\n");
    std::fs::write(root.path().join("src/m0.rs"), text).into_diagnostic()?;
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let before = cordial::read_run_metrics(&store);
    project()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let after = cordial::read_run_metrics(&store);
    let said: Vec<&String> = after
        .values()
        .keys()
        .filter(|name| name.starts_with("stale.") && name.ends_with(".memos") && after.values().get(*name) != before.values().get(*name))
        .collect();
    assert!(said.iter().any(|name| name.contains("direct_facts_contents")), "the file that was edited is what made its memos out of date: {said:?}");
    Ok(())
}

/// The files of an earlier load are read ahead of the loader by threads of their own, so that a restored run does not wait for the disk for each of them in turn
/// when the machine has lost them from its cache: 12,000 files took 27.7 s to arrive in one run and 0.13 s in the next.
#[test]
fn a_restored_run_reads_the_files_of_the_load_before_it_ahead_of_the_loader() -> Result<()> {
    cordial::init_tracing();
    let root = workspace(4)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let paths = paths(root.path(), 4);
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    let mut read_ahead = Vec::new();
    for _ in 0..2 {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()?;
        cordial::write_run_metrics(&store).into_diagnostic()?;
        let metrics = cordial::read_run_metrics(&store);
        read_ahead.push(metrics.values().get("load.readahead.files").copied().unwrap_or(0));
    }
    // What the second run reads ahead is what the first run's load found: the files of the project and of the toolchain it is made of.
    assert!(read_ahead[1] > read_ahead[0], "the second load reads ahead the files the first one found: {read_ahead:?}");
    Ok(())
}

/// A run says what each cfg context cost (its stages, the queries it ran, the memos it found out of date, the files it holds), one set of numbers for each, so
/// that 373 contexts that cost 95 s can be told apart: whether they cost alike, or a few cost most, or what they cost follows what they reach.
#[test]
fn a_run_says_what_each_cfg_context_cost() -> Result<()> {
    cordial::init_tracing();
    let root = workspace(4)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(ATOMS.iter().map(|atom| SemanticContextKey::enabling([*atom])).collect())
        .with_cfg_planning(CfgPlanning::Explicit);
    let paths = paths(root.path(), 4);
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let before = cordial::read_run_metrics(&store);
    SourceDatabase::load_saved(root.path(), &options, Some(saved))
        .into_diagnostic()?
        .project(&CrateTarget::new("host", root.path()), &paths)
        .into_diagnostic()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let after = cordial::read_run_metrics(&store);
    let each = |what: &str| -> usize {
        after.values().keys().filter(|name| name.starts_with("context_cost.") && name.ends_with(what) && !before.values().contains_key(*name)).count()
    };
    let mut causes: Vec<(&String, u64)> = after.values().iter().filter(|(name, _)| name.starts_with("stale.") && name.ends_with(".memos")).map(|(name, count)| (name, *count)).collect();
    causes.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    tracing::info!(target: "cordial::specimen", causes = ?causes.iter().take(14).collect::<Vec<_>>(), "what made memos out of date while the contexts were analysed");
    assert!(each("harvested_ms") >= ATOMS.len(), "each context says its stages: {:?}", after.values().keys().filter(|name| name.starts_with("context_cost.")).take(6).collect::<Vec<_>>());
    assert!(each("executed") >= ATOMS.len() && each("verified_edges") >= ATOMS.len() && each("held_files") >= ATOMS.len(), "and what it ran, verified and holds");
    Ok(())
}

/// What a run said of the activity of the functions: how many times a function was said active, how many nodes it was written to, and how many files were scanned for their functions.
#[derive(Clone, Default)]
struct Activity(std::sync::Arc<std::sync::Mutex<Vec<(u64, u64, u64)>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Activity {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Fields((u64, u64, u64));
        impl tracing::field::Visit for Fields {
            fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                match field.name() {
                    "said" => self.0.0 = value,
                    "written" => self.0.1 = value,
                    "scans" => self.0.2 = value,
                    _ => {}
                }
            }
            fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        }
        if event.metadata().target() == "cordial::semantic::activity" {
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0.lock().expect("a lock").push(fields.0);
        }
    }
}

#[test]
fn what_the_contexts_say_of_the_activity_of_a_function_is_written_once_and_a_file_no_context_changes_is_scanned_once() -> Result<()> {
    use tracing_subscriber::{Layer, filter::Targets, layer::SubscriberExt};
    cordial::init_tracing();
    let files = 12;
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(ATOMS.iter().map(|atom| SemanticContextKey::enabling([*atom])).collect())
        .with_cfg_planning(CfgPlanning::Explicit);
    let paths = paths(root.path(), files);
    let activity = Activity::default();
    let subscriber = tracing_subscriber::registry()
        .with(activity.clone().with_filter(Targets::new().with_target("cordial::semantic::activity", tracing::Level::INFO)))
        .with(cordial::tracing_fmt_layer());
    tracing::subscriber::with_default(subscriber, || {
        SourceDatabase::load_saved(root.path(), &options, Some(saved))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()
    })?;
    let said = activity.0.lock().expect("a lock").clone();
    let (pushes, written, scans) = said.iter().fold((0, 0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1, sum.2 + one.2));
    assert!(written > 0, "the activity of the functions was written: {said:?}");
    assert!(
        pushes >= written * (ATOMS.len() as u64 - 1),
        "a function is said active by each context that has it, and its list is written once: {pushes} said, {written} written"
    );
    assert!(scans <= paths.len() as u64, "a file is scanned for its functions once and not by each of the {} contexts: {scans} scans of {} files", ATOMS.len(), paths.len());
    Ok(())
}

/// What the contexts of a run after a leaf file was edited verified and ran, summed, over a package of `files` files.
fn spent_by_the_contexts_of_a_run_after_an_edit(files: usize) -> Result<BTreeMap<String, u64>> {
    cordial::init_tracing();
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(ATOMS.iter().map(|atom| SemanticContextKey::enabling([*atom])).chain([SemanticContextKey::new(Vec::<String>::new(), ["feature=\"allows\""])]).collect())
        .with_cfg_planning(CfgPlanning::Explicit);
    let paths = paths(root.path(), files);
    ran_in(root.path(), &options, &saved, &paths)?;
    let mut text = std::fs::read_to_string(root.path().join("src/m0.rs")).into_diagnostic()?;
    text.push_str("\npub const EDIT: u32 = 1;\n");
    std::fs::write(root.path().join("src/m0.rs"), text).into_diagnostic()?;
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let before = cordial::read_run_metrics(&store);
    // The queries a run executes are counted by the layer that reads Salsa's events (and the rows of the contexts by the one that reads the run's own): without them a run says it executed none.
    {
        use tracing_subscriber::{Layer, layer::SubscriberExt};
        let counting = tracing_subscriber::registry()
            .with(cordial::LiveLayer.with_filter(cordial::live_filter()))
            .with(cordial::MetricsLayer.with_filter(cordial::metrics_filter_with(false)))
            .with(cordial::tracing_fmt_layer());
        tracing::subscriber::with_default(counting, || {
            SourceDatabase::load_saved(root.path(), &options, Some(saved))
                .into_diagnostic()?
                .project(&CrateTarget::new("host", root.path()), &paths)
                .into_diagnostic()
                .map(|_| ())
        })?;
    }
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let after = cordial::read_run_metrics(&store);
    let mut sums: BTreeMap<String, u64> = BTreeMap::new();
    // What the first contexts pay once for the run (the gates of every file are read, and each module is found) is not what a context costs: the two that
    // verified the most are left out, and the rest are summed.
    let mut each: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for (name, value) in after.values() {
        if let Some(rest) = name.strip_prefix("context_cost.") {
            let (context, part) = rest.rsplit_once('.').unwrap_or((rest, rest));
            let was = before.values().get(name).copied().unwrap_or(0);
            each.entry(context.to_owned()).or_default().insert(part.to_owned(), value.saturating_sub(was));
        }
    }
    let mut by_cost: Vec<(u64, String)> = each.iter().map(|(context, parts)| (parts.get("verified_memos").copied().unwrap_or(0), context.clone())).collect();
    by_cost.sort();
    for (_, context) in by_cost.iter().rev().take(2) {
        each.remove(context);
    }
    for parts in each.values() {
        for (part, value) in parts {
            *sums.entry(part.clone()).or_default() += value;
        }
    }
    Ok(sums)
}

#[test]
fn what_a_context_after_the_first_two_verifies_grows_by_no_more_than_a_memo_for_each_file_nothing_reaches() -> Result<()> {
    let small = spent_by_the_contexts_of_a_run_after_an_edit(12)?;
    let large = spent_by_the_contexts_of_a_run_after_an_edit(36)?;
    tracing::info!(target: "cordial::specimen", ?small, ?large, "what the contexts of a run after an edit spent");
    // A context walks nothing of a file that no gate reaches and nothing says: what it runs or finds out of date does not grow, and the memos it verifies
    // grow by no more than one for each file and context, and the edges they walk by eight (before the gates were read once, the owners and cells of
    // modules were found by key, and the inventories of files a context cannot change were not read, it was eight memos and forty-five edges).
    let contexts = ATOMS.len() as u64 + 1 - 2;
    let added = 24;
    for (part, allowed) in [("executed", 0), ("stale_memos", 0), ("verified_memos", added * contexts), ("verified_edges", added * contexts * 8)] {
        let (a, b) = (small.get(part).copied().unwrap_or(0), large.get(part).copied().unwrap_or(0));
        assert!(b <= a + allowed, "the contexts' {part} grow with the files: {a} over 12 files, {b} over 36, and {allowed} are allowed: {small:?} {large:?}");
    }
    Ok(())
}
