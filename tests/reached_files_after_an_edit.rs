//! What a context re-reads after an edit, when it reaches every file.
//!
//! Amenable puts `#[cfg_attr(not(kani), tracing::instrument)]` on thousands of functions, so the context that turns `kani` on reaches nearly every file, as it must: what is
//! instrumented there is not what is instrumented in the ordinary build. An incremental run after an edit to one file executed 559,000 queries in that context, for files the edit
//! could not have touched. The measure is the growth: the same edit with more files that the context reaches and the edit does not, and how many more queries the context ran.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::PathBuf;

/// What a crate has besides the files that each have the attribute.
#[derive(Clone, Copy, Default)]
struct Shape {
    /// A type in each file that `kani` makes not derive anything.
    derived: bool,
    /// A function in each file that compares two values of that type.
    asks: bool,
    /// A module, in a file of its own, that only `kani` declares.
    gated: bool,
    /// Macro calls in the root file that only `kani` declares, each making a type and an impl.
    calls: usize,
}

/// A crate of `files` files, each with a function that `kani` makes not instrumented, one that calls it, and a type that `kani` makes not derive anything (nothing asks for what it derives).
fn workspace(files: usize, shape: Shape, attribute: &str) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: &str| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")?;
    let Shape { derived, asks, gated, calls } = shape;
    let mut library = String::from("#[cfg(kani)]\npub fn harness() {}\n");
    if calls > 0 {
        // The calls are in a module of their own, declared before the macro is: a module that defines a macro is made again whatever the map before says, and so is one that
        // inherits the textual scope of a macro that is defined before it.
        library.push_str("pub mod made;\n#[macro_export]\nmacro_rules! make { ($n:ident) => { pub struct $n; impl $n { pub fn get(&self) -> u32 { 1 } } }; }\n");
        write("src/made.rs", &(0..calls).map(|call| format!("#[cfg(kani)]\ncrate::make!(Made{call});\n")).collect::<String>())?;
    }
    // A crate with a trait impl that no context touches, as a crate of any size has: the derives are not its only ones.
    if derived {
        library.push_str("pub struct Plain;\nimpl Clone for Plain { fn clone(&self) -> Self { Plain } }\n");
    }
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        write(
            &format!("src/m{file}.rs"),
            &format!(
                "{attribute}\npub fn f{file}() -> u32 {{ g{file}() }}\n{attribute}\npub fn g{file}() -> u32 {{ {file} }}\n\
                 {}",
                if derived { format!("#[cfg_attr(not(kani), derive(Clone, Debug, PartialEq))]\npub struct S{file}(pub u32);\n{}", if asks { format!("pub fn copies{file}(s: &S{file}) -> bool {{ s == s }}\n") } else { String::new() }) } else { String::new() }
            ),
        )?;
    }
    if gated {
        library.push_str("#[cfg(kani)]\npub mod proofs;\n");
        write("src/proofs.rs", "pub fn proof() -> u32 { 1 }\npub fn another() -> u32 { proof() }\n")?;
    }
    write("src/lib.rs", &library)?;
    Ok(root)
}

/// What the context ran in a run after an edit of `src/m0.rs`, over `files` files: the queries it executed, and the files it read.
fn ran_after_an_edit(files: usize, shape: Shape) -> Result<(u64, u64, u64, std::collections::BTreeMap<String, u64>)> {
    cordial::init_tracing();
    let root = workspace(files, shape, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut paths: Vec<PathBuf> = vec![root.path().join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    // The queries a run executes and the rows of its contexts are counted by the layers `init_tracing` installs.
    let run = || -> Result<()> {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()
            .map(|_| ())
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
    tracing::info!(target: "cordial::specimen", files, derived = shape.derived, causes = ?causes.iter().take(30).collect::<Vec<_>>(), "what made memos out of date in the context");
    let rows: Vec<_> = cordial::read_run_metrics(&store).contexts().iter().skip(before).cloned().collect();
    assert_eq!(rows.len(), 1, "the one context is analysed once: {rows:?}");
    let row = &rows[0];
    tracing::info!(target: "cordial::specimen", files, ?row, "what the context did after the edit");
    Ok((*row.executed(), *row.verified_memos(), *row.files_read(), ran))
}

/// What `growth` found: executions over the small crate, over the large one, and the queries that ran more.
type Growth = (u64, u64, Vec<(i64, String)>);

/// What a run after an edit to one file executes more of over 36 files than over 12, for a crate of the shape.
fn growth(shape: Shape) -> Result<Growth> {
    let (small, _, _, small_ran) = ran_after_an_edit(12, shape)?;
    let (large, _, _, large_ran) = ran_after_an_edit(36, shape)?;
    assert!(small > 0 && large > small, "the queries the context executes are counted: {small} over 12 files, {large} over 36");
    let mut grew: Vec<(i64, String)> = large_ran.iter().map(|(name, count)| (*count as i64 - small_ran.get(name).copied().unwrap_or(0) as i64, name.clone())).filter(|(by, _)| *by > 0).collect();
    grew.sort_by_key(|(by, _)| std::cmp::Reverse(*by));
    tracing::info!(target: "cordial::specimen", derived = shape.derived, small, large, grew = ?grew.iter().take(12).collect::<Vec<_>>(), "what the context ran over 12 files and over 36, and which queries ran more");
    Ok((small, large, grew))
}

/// `#[cfg_attr(not(kani), tracing::instrument)]`, the shape of most of amenable: what an attribute that nothing calls adds or takes away is no reason to run the signature, the
/// bodies or the inference of a function that the edit did not reach.
#[test]
fn an_attribute_that_nothing_calls_makes_a_context_run_nothing_again_in_files_the_edit_did_not_reach() -> Result<()> {
    let (small, large, grew) = growth(Shape::default())?;
    // What runs again for each file that has the attribute is what reads the atom: its item tree, the flags of its attributes and the declarations of its module. Not the
    // signature, the predicates, the environment, the body and the inference of each function in it, which was 26 queries for each file.
    assert!(large <= small + (36 - 12) * 8, "the queries the context executes grow by more than the readers of the atom for each file the edit cannot reach: {small} over 12 files, {large} over 36: {grew:?}");
    Ok(())
}

/// `#[cfg_attr(not(kani), derive(Clone, Debug, PartialEq))]` on a type that nothing asks for the impls of: the derive is removed by the context, and the functions beside the type
/// in its file read nothing of what it derived.
#[test]
fn a_derive_that_nothing_asks_for_makes_a_context_run_nothing_again_in_the_functions_beside_it() -> Result<()> {
    let (small, large, grew) = growth(Shape { derived: true, ..Shape::default() })?;
    // What names a macro in an attribute is resolved from the scope that holds the item and not from inside it: from inside a function it is the function's signature and the
    // scopes of its expressions that run, for every function in every file the context reaches.
    for query in ["FunctionSignature", "ExprScopes", "StructSignature"] {
        let more: i64 = grew.iter().filter(|(_, name)| name.starts_with(query)).map(|(by, _)| *by).sum();
        assert_eq!(more, 0, "{query} runs again for items nothing asks about: {grew:?}");
    }
    assert!(large <= small + (36 - 12) * 8, "the queries the context executes grow by more than the readers of the atom for each file the edit cannot reach: {small} over 12 files, {large} over 36: {grew:?}");
    Ok(())
}

/// The same derive, with a function that compares two values of the type, in a process that took up the saved state: what asks for the impls of the crate runs again when
/// its impls changed, for the keys that changed and not for every key of the crate. Before the impls of the cells of a restored state were taken up, the process had none
/// before them to say what changed against, said every key had, and the facts and the inference of every function that asked anything of the crate's impls ran again: 144 and 96
/// more of them over 24 more files, and now what is left is the function that compares, once in the ordinary build and once in the context (48 and 48).
#[test]
fn a_restored_run_says_which_impls_changed_and_not_that_all_of_them_did() -> Result<()> {
    let (_, _, grew) = growth(Shape { derived: true, asks: true, ..Shape::default() })?;
    let more = |query: &str| grew.iter().find(|(_, name)| name.starts_with(query)).map_or(0, |(by, _)| *by);
    let files_more = 36 - 12;
    assert!(more("direct_facts") <= files_more * 2, "the facts of functions that ask nothing of the impls run again for each file: {grew:?}");
    assert!(more("InferenceResult") <= files_more * 2, "the inference of functions that ask nothing of the impls runs again for each file: {grew:?}");
    Ok(())
}

/// A module that only `kani` declares, in a file of its own: the context turns it on, and what turns on is the module's own files. The files beside it run no more for it than
/// they do for the same crate without it: one query for each file at most (the table of the files' owners, which is read by key).
#[test]
fn a_module_that_only_the_context_declares_makes_a_context_run_nothing_more_in_files_beside_it() -> Result<()> {
    let (small_without, large_without, _) = growth(Shape::default())?;
    let (small, large, grew) = growth(Shape { gated: true, ..Shape::default() })?;
    let without = large_without as i64 - small_without as i64;
    let with = large as i64 - small as i64;
    assert!(with <= without + (36 - 12), "the context runs {with} more over 24 more files for a module that only it declares, against {without} without it: {grew:?}");
    Ok(())
}

/// What the contexts of a run executed, by query, and what those of the run after it did on the state the first saved, with nothing edited between them.
fn contexts_executed_by_two_runs(files: usize, shape: Shape) -> Result<(std::collections::BTreeMap<String, u64>, std::collections::BTreeMap<String, u64>)> {
    cordial::init_tracing();
    let root = workspace(files, shape, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut paths: Vec<PathBuf> = vec![root.path().join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    if shape.calls > 0 {
        paths.push(root.path().join("src/made.rs"));
    }
    let run = || -> Result<()> {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()
            .map(|_| ())
    };
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    let in_the_contexts = |metrics: &cordial::RunMetrics| -> std::collections::BTreeMap<String, u64> {
        metrics
            .values()
            .iter()
            .filter(|(name, _)| name.starts_with("segment_executed.projection_contexts_") && name.ends_with(".executions"))
            .map(|(name, count)| (name.clone(), *count))
            .collect()
    };
    run()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let first_rows = metrics.contexts().len();
    let first_values = in_the_contexts(&metrics);
    let first: u64 = metrics.contexts().iter().map(|row| *row.executed()).sum();
    run()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let second: u64 = metrics.contexts()[first_rows..].iter().map(|row| *row.executed()).sum();
    let second_values = in_the_contexts(&metrics);
    let by_query = |now: &std::collections::BTreeMap<String, u64>, before: &std::collections::BTreeMap<String, u64>| -> Vec<(u64, String)> {
        let mut found: Vec<(u64, String)> =
            now.iter().map(|(name, count)| (count.saturating_sub(before.get(name).copied().unwrap_or(0)), name.clone())).filter(|(count, _)| *count > 0).collect();
        found.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
        found
    };
    tracing::info!(target: "cordial::specimen", first, second, first_ran = ?by_query(&first_values, &Default::default()), second_ran = ?by_query(&second_values, &first_values), "what the contexts of two runs executed");
    let ran = |now: &std::collections::BTreeMap<String, u64>, before: &std::collections::BTreeMap<String, u64>| -> std::collections::BTreeMap<String, u64> {
        now.iter().map(|(name, count)| (name.clone(), count.saturating_sub(before.get(name).copied().unwrap_or(0)))).collect()
    };
    Ok((ran(&first_values, &Default::default()), ran(&second_values, &first_values)))
}

/// What only a context makes (macro calls that only it declares, and the impls they make) is saved with the state after the flips, so that the next run's flip in verifies the
/// queries that are saved and does not make them: the expanders, the arguments, the items of the impls, and what each file says. What is not saved (the parse and the ast
/// ids of a file) is made again.
#[test]
fn what_only_the_context_makes_and_is_saved_is_not_made_again_by_the_run_after_it() -> Result<()> {
    let (first, second) = contexts_executed_by_two_runs(1, Shape { calls: 12, ..Shape::default() })?;
    let of = |ran: &std::collections::BTreeMap<String, u64>, query: &str| ran.get(&format!("segment_executed.projection_contexts_{query}.executions")).copied().unwrap_or(0);
    // (The items of the impls are not read at all now: nothing asks for them once the keys of the functions the flip makes are not built, which read their sources.)
    for query in ["expand_pure_macro_of", "macrocallid_macro_arg", "macrocallid_parse_macro_expansion", "macro_item_tree_query"] {
        assert!(of(&first, query) >= 12, "not vacuous: the first run's contexts execute {query} for each call: {first:?}");
        assert_eq!(of(&second, query), 0, "the run after executes {query} again for what only the context makes: {second:?}");
    }
    // And what each file the context reads says.
    assert!(of(&first, "file_item_tree_stamp") >= 1, "not vacuous: the first run's contexts execute the stamps: {first:?}");
    assert_eq!(of(&second, "file_item_tree_stamp"), 0, "the run after executes the stamps again, which are saved: {second:?}");
    Ok(())
}

/// What the pass reads before it writes any cfg is the ordinary state's: it stays in it, and is saved with it.
#[test]
fn what_is_read_before_the_cfg_is_written_is_saved_as_the_ordinary_states() -> Result<()> {
    let (first, second) = executed_by_two_whole_runs(1, Shape { calls: 12, ..Shape::default() })?;
    assert!(first.get("crate_files").copied().unwrap_or(0) >= 1, "not vacuous: the first run executes crate_files: {first:?}");
    assert_eq!(second.get("crate_files").copied().unwrap_or(0), 0, "the run after executes crate_files again, which is saved: {second:?}");
    Ok(())
}

/// Going into a flip whose map an earlier run saved, with nothing changed since, takes every module of it but the root, which the collection starts from: so it lowers the
/// root's item tree and no other, however many modules have its macro in scope.
#[test]
fn a_flip_in_whose_saved_map_nothing_differs_from_lowers_only_the_roots_item_tree() -> Result<()> {
    let of = |ran: &std::collections::BTreeMap<String, u64>| ran.get("segment_executed.projection_contexts_file_item_tree_query.executions").copied().unwrap_or(0);
    for files in [1, 6] {
        let (first, second) = contexts_executed_by_two_runs(files, Shape { calls: 12, ..Shape::default() })?;
        assert!(of(&first) > u64::try_from(files).unwrap_or(0), "not vacuous: the first run's contexts lower the trees: {first:?}");
        assert_eq!(of(&second), 1, "the run after lowers more than the root's tree with {files} files: {second:?}");
    }
    Ok(())
}

/// Saving is of the diff: once the results a context's flips keep are in the state, a run that changes nothing encodes none of them again.
#[test]
fn a_run_that_changes_nothing_encodes_no_kept_result_again() -> Result<()> {
    cordial::init_tracing();
    let root = workspace(2, Shape { calls: 12, ..Shape::default() }, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])]).with_cfg_planning(CfgPlanning::Explicit);
    let paths: Vec<PathBuf> = ["src/lib.rs", "src/m0.rs", "src/m1.rs", "src/made.rs"].iter().map(|path| root.path().join(path)).collect();
    let run = || -> Result<u64> {
        let before = salsa::kept_results().encoded;
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()?;
        Ok(salsa::kept_results().encoded - before)
    };
    let first = run()?;
    assert!(first > 0, "not vacuous: the first run's flips keep results, and they are saved");
    let (second, third) = (run()?, run()?);
    assert_eq!(third, 0, "a run that changes nothing encodes kept results again (the first {first}, the second {second})");
    Ok(())
}

/// What a run had no use for is marked once, by the run's last target and not by one that others follow.
#[test]
fn a_run_marks_what_it_had_no_use_for_after_its_last_target_only() -> Result<()> {
    cordial::init_tracing();
    let root = workspace(2, Shape { calls: 12, ..Shape::default() }, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])]).with_cfg_planning(CfgPlanning::Explicit);
    let paths: Vec<PathBuf> = ["src/lib.rs", "src/m0.rs", "src/m1.rs", "src/made.rs"].iter().map(|path| root.path().join(path)).collect();
    let run = |more_follow: bool| -> Result<u64> {
        let before = salsa::kept_results().marked;
        let mut session = SourceDatabase::load_saved(root.path(), &options, Some(saved.clone())).into_diagnostic()?;
        session.more_targets_follow(more_follow);
        session.project(&CrateTarget::new("host", root.path()), &paths).into_diagnostic()?;
        Ok(salsa::kept_results().marked - before)
    };
    assert_eq!(run(false)?, 0, "what the first run's flips computed is in use");
    assert_eq!(run(true)?, 0, "a target that others follow marks nothing");
    assert!(run(false)? > 0, "not vacuous: a run that changes nothing asks for few of the kept results, and the rest are marked");
    Ok(())
}

/// What a flip computes is saved whether or not it declares anything the ordinary build does not: here the context only takes an attribute off, in several files, and the run
/// after computes none of what the first one's flip did that is saved.
#[test]
fn what_a_flip_that_declares_nothing_computes_is_saved() -> Result<()> {
    let (first, second) = contexts_executed_by_two_runs(4, Shape::default())?;
    let of = |ran: &std::collections::BTreeMap<String, u64>| -> u64 {
        ["attr_flag_bits", "direct_facts", "file_item_tree_stamp"].iter().map(|query| ran.get(&format!("segment_executed.projection_contexts_{query}.executions")).copied().unwrap_or(0)).sum()
    };
    assert!(of(&first) >= 4, "not vacuous: the first run's flip computes saved results for each file: {first:?}");
    assert_eq!(of(&second), 0, "the run after computes them again: {second:?}");
    Ok(())
}

/// What each region of the warm run executed of the queries named, as the run's metrics say it: the values after the run less the values after the cold one.
fn executed_by_region(files: usize, shape: Shape, queries: &[&str]) -> Result<std::collections::BTreeMap<String, u64>> {
    cordial::init_tracing();
    let root = workspace(files, shape, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut paths: Vec<PathBuf> = vec![root.path().join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    let run = || -> Result<()> {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()
            .map(|_| ())
    };
    run()?;
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let cold = cordial::read_run_metrics(&store).values().clone();
    let mut text = std::fs::read_to_string(root.path().join("src/m0.rs")).into_diagnostic()?;
    text.push_str("\npub const EDIT: u32 = 1;\n");
    std::fs::write(root.path().join("src/m0.rs"), text).into_diagnostic()?;
    run()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let warm = cordial::read_run_metrics(&store).values().clone();
    Ok(warm
        .iter()
        .filter(|(name, _)| name.starts_with("segment_executed.") && name.ends_with(".executions") && queries.iter().any(|query| name.contains(query)))
        .map(|(name, count)| (name.clone(), count.saturating_sub(cold.get(name).copied().unwrap_or(0))))
        .filter(|(_, count)| *count > 0)
        .collect())
}

/// Putting the ordinary cfg back puts back the ordinary state's memos as they were, and does not lower again the item tree of each file the context reached: 4 files, and the
/// flip out ran every one of their trees again.
#[test]
fn putting_the_ordinary_cfg_back_lowers_no_item_tree_again() -> Result<()> {
    let by_region = executed_by_region(4, Shape::default(), &["file_item_tree_query"])?;
    let lowered_when_it_flips_out: u64 = by_region.iter().filter(|(name, _)| name.contains("finish_flips")).map(|(_, count)| *count).sum();
    let lowered_when_it_flips_in: u64 = by_region.iter().filter(|(name, _)| name.contains("projection_contexts_")).map(|(_, count)| *count).sum();
    // Not the trees of the files the edit left alone: what the flips computed of them is saved after them.
    assert!(lowered_when_it_flips_in >= 1, "not vacuous: the flip in lowers the tree of what the edit reached: {by_region:?}");
    assert_eq!(lowered_when_it_flips_out, 0, "the flip out lowers item trees again: {by_region:?}");
    Ok(())
}

/// Coming out of a flip puts back the ordinary map, and does not make it again: whatever the crate declares, macros included.
#[test]
fn putting_the_ordinary_cfg_back_makes_no_definition_map_again() -> Result<()> {
    let by_region = executed_by_region(4, Shape { calls: 12, ..Shape::default() }, &["crate_local_def_map", "file_item_tree_query"])?;
    let when = |region: &str| -> u64 { by_region.iter().filter(|(name, _)| name.contains(region)).map(|(_, count)| *count).sum() };
    assert!(when("projection_contexts_") >= 1, "not vacuous: the flip in makes the map: {by_region:?}");
    assert_eq!(when("finish_flips"), 0, "the flip out makes again what the layer should have put back: {by_region:?}");
    Ok(())
}

/// What the whole of a run executes, by query, for two runs on the same state with nothing edited between them: the second is the floor of a restored run.
fn executed_by_two_whole_runs(files: usize, shape: Shape) -> Result<(std::collections::BTreeMap<String, u64>, std::collections::BTreeMap<String, u64>)> {
    cordial::init_tracing();
    let root = workspace(files, shape, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut paths: Vec<PathBuf> = vec![root.path().join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    if shape.calls > 0 {
        paths.push(root.path().join("src/made.rs"));
    }
    if shape.gated {
        paths.push(root.path().join("src/proofs.rs"));
    }
    let run = || -> Result<std::collections::BTreeMap<String, u64>> {
        let before = cordial::LiveStatus::global().run_counts();
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()?;
        Ok(cordial::LiveStatus::global().ran_since(&before, usize::MAX).into_iter().collect())
    };
    let first = run()?;
    let second = run()?;
    Ok((first, second))
}

/// A run that changes nothing, on the state a run saved, executes what its flips need of the files they reach, and nothing for each macro call that only the context declares: the
/// calls are 6 or 30 and the run after executes the same.
#[test]
fn a_run_that_changes_nothing_executes_nothing_for_each_macro_call_only_the_context_declares() -> Result<()> {
    let (few_first, few) = executed_by_two_whole_runs(1, Shape { calls: 6, ..Shape::default() })?;
    let (many_first, many) = executed_by_two_whole_runs(1, Shape { calls: 30, ..Shape::default() })?;
    let total = |ran: &std::collections::BTreeMap<String, u64>| -> u64 { ran.iter().filter(|(name, _)| name.as_str() != "new_revision").map(|(_, count)| *count).sum() };
    assert!(total(&many_first) > total(&few_first) + 24, "not vacuous: the first run makes work for each call: {} over 6 calls, {} over 30", total(&few_first), total(&many_first));
    let by_query = |ran: &std::collections::BTreeMap<String, u64>| ran.iter().filter(|(_, count)| **count > 0).map(|(name, count)| format!("{name} {count}")).collect::<Vec<_>>();
    assert_eq!(total(&many), total(&few), "the run after executes more for more calls: {:?} against {:?}", by_query(&few), by_query(&many));
    Ok(())
}

/// What the run after an edit of `src/lib.rs` executes, by query, on the state the run before saved. The edit is what `edit` makes of the text.
fn executed_by_the_run_after_an_edit(files: usize, shape: Shape, edit: impl Fn(String) -> String) -> Result<std::collections::BTreeMap<String, u64>> {
    cordial::init_tracing();
    let root = workspace(files, shape, "#[cfg_attr(not(kani), tracing::instrument)]")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut paths: Vec<PathBuf> = vec![root.path().join("src/lib.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    if shape.calls > 0 {
        paths.push(root.path().join("src/made.rs"));
    }
    let run = || -> Result<()> {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()
            .map(|_| ())
    };
    run()?;
    let text = std::fs::read_to_string(root.path().join("src/lib.rs")).into_diagnostic()?;
    let edited = edit(text.clone());
    assert_ne!(edited, text, "not vacuous: the edit changes the file");
    std::fs::write(root.path().join("src/lib.rs"), edited).into_diagnostic()?;
    let before = cordial::LiveStatus::global().run_counts();
    run()?;
    Ok(cordial::LiveStatus::global().ran_since(&before, usize::MAX).into_iter().collect())
}

/// An edit of one file executes what reads that file, and nothing for each macro call that only the context declares in a file the edit did not touch: the calls are 6 or 30 and
/// the run after the edit executes the same. Amenable's run after a constant added to one crate parsed 93,000 macro expansions, 56,000 of them to verify the state before saving it.
#[test]
fn an_edit_executes_nothing_for_each_macro_call_only_the_context_declares_in_a_file_it_did_not_touch() -> Result<()> {
    let a_constant = |text: String| text + "\npub const EDIT: u32 = 1;\n";
    let few = executed_by_the_run_after_an_edit(2, Shape { calls: 6, ..Shape::default() }, a_constant)?;
    let many = executed_by_the_run_after_an_edit(2, Shape { calls: 30, ..Shape::default() }, a_constant)?;
    let total = |ran: &std::collections::BTreeMap<String, u64>| -> u64 { ran.iter().filter(|(name, _)| name.as_str() != "new_revision").map(|(_, count)| *count).sum() };
    let mut grew: Vec<(i64, &String)> = many.iter().map(|(name, count)| (*count as i64 - few.get(name).copied().unwrap_or(0) as i64, name)).filter(|(by, _)| *by > 0).collect();
    grew.sort_by_key(|(by, _)| std::cmp::Reverse(*by));
    tracing::info!(target: "cordial::specimen", few = total(&few), many = total(&many), grew = ?grew, "what the run after an edit executed over 6 calls and over 30");
    assert!(total(&few) > 0, "not vacuous: the edit makes the run after execute something: {few:?}");
    assert_eq!(total(&many), total(&few), "the run after the edit executes more for more calls it did not touch: {grew:?}");
    Ok(())
}
