//! A context is read in the files it can change, and in no others, and the analysis says what it says of reading them all.
//!
//! A flipped context was read in every function of every file of the crates it flips: a walk of all the memos of a file that no flipped gate
//! reaches, 32 for each, in each context. Which files a context can change what is read of is known from the gates of the files alone (see
//! `contexts::relevance`), and a file it cannot is not read. What this proves is that the files not read are those the context could not
//! change: the same project, in shapes that a gate reaches by a name, a macro, a trait, a glob, an attribute and another crate, analysed
//! with every file read and with the others skipped says the same of every function, cold, and restored after an edit. And that what is
//! skipped is skipped: the files that hold nothing the context reaches are no memo walked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cordial::{
    BasicQuery, CfgPlanning, CrateIr, CrateTarget, IrView, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase, StoreLayout,
};
use miette::{IntoDiagnostic, Result};

/// The files of a crate and what each is for: a gate, what calls it by name, what a macro makes under a cfg and what calls the macro, a
/// gated impl and what calls its method, a gated module a glob brings in, a `cfg_attr` that adds a derive, another crate's gate, and files
/// that hold nothing a gate reaches.
const FILES: &[(&str, &str)] = &[
    ("src/lib.rs", "pub mod gated;\npub mod callers;\npub mod made;\npub mod uses_made;\npub mod shapes;\npub mod globbed;\npub mod across;\npub mod plain0;\npub mod plain1;\npub mod extra;\n#[cfg(kani)]\npub fn harness() {}\n"),
    ("src/gated.rs", "#[cfg(kani)]\npub fn by_kani() -> u8 { 1 }\n#[cfg(not(kani))]\npub fn unless_kani() -> u8 { 2 }\n"),
    ("src/callers.rs", "pub fn calls_it() -> u8 { crate::gated::by_kani() }\npub fn calls_the_other() -> u8 { crate::gated::unless_kani() }\n"),
    ("src/made.rs", "#[macro_export]\nmacro_rules! made { ($name:ident) => { #[cfg(kani)] pub fn $name() -> u8 { 3 } }; }\n"),
    ("src/uses_made.rs", "crate::made!(from_the_macro);\npub fn uses_it() -> u8 { from_the_macro() }\n"),
    ("src/shapes.rs", "pub trait Speaks { fn speak(&self) -> u8; }\npub struct Dog;\n#[cfg(kani)]\nimpl Speaks for Dog { fn speak(&self) -> u8 { 4 } }\npub fn hears(dog: &Dog) -> u8 { dog.speak() }\n"),
    ("src/globbed.rs", "use crate::extra::*;\npub fn from_the_glob() -> u8 { in_the_extra() }\n"),
    ("src/across.rs", "pub fn from_the_dependency() -> u8 { dep::in_the_dependency() }\n"),
    ("src/plain0.rs", "pub fn p0() -> u8 { 0 }\npub fn q0() -> u8 { p0() }\n"),
    ("src/plain1.rs", "pub fn p1() -> u8 { 1 }\npub fn q1() -> u8 { p1() + crate::plain0::p0() }\n"),
];

/// A file whose `cfg_attr` adds a derive, and another that calls the method the derive adds without saying its name anywhere that a gate does.
const DERIVED: &[(&str, &str)] = &[
    ("src/derived.rs", "#[cfg_attr(kani, derive(Clone))]\npub struct Copyable(pub u8);\n"),
    ("src/clones.rs", "pub fn clones(item: &crate::derived::Copyable) -> crate::derived::Copyable { item.clone() }\n"),
];

fn project(root: &Path, extra: &[(&str, &str)]) -> Result<Vec<PathBuf>> {
    let write = |path: &str, text: &str| -> Result<()> {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write(
        "Cargo.toml",
        "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\nmembers=['dep']\n[dependencies]\ndep={path='dep'}\n",
    )?;
    write("dep/Cargo.toml", "[package]\nname='dep'\nversion='0.1.0'\nedition='2024'\n")?;
    write("dep/src/lib.rs", "#[cfg(kani)]\npub fn in_the_dependency() -> u8 { 5 }\n")?;
    let mut paths = Vec::new();
    for (path, text) in FILES.iter().chain(extra) {
        write(path, text)?;
        paths.push(root.join(path));
    }
    write("src/extra.rs", "#[cfg(kani)]\npub fn in_the_extra() -> u8 { 6 }\n")?;
    paths.push(root.join("src/extra.rs"));
    // What is not in the list of modules is added to it: the files of `extra` are modules too.
    let modules: String = extra.iter().map(|(path, _)| format!("pub mod {};\n", path.trim_start_matches("src/").trim_end_matches(".rs"))).collect();
    write("src/lib.rs", &format!("{}{modules}", FILES[0].1))?;
    Ok(paths)
}

/// What the analysis says of each function, by name, without ids or places (ids are numbered as a run meets them, and an edit moves things).
fn said(graph: &CrateIr) -> Result<BTreeMap<String, serde_json::Value>> {
    fn plain(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                map.retain(|key, _| {
                    !["definition", "range", "start", "end", "line", "column", "offset", "digest"].iter().any(|place| key.contains(place))
                });
                if let Some(serde_json::Value::Object(target)) = map.get_mut("target")
                    && let Some(id) = target.get_mut("Function")
                {
                    *id = serde_json::Value::from(0);
                }
                map.values_mut().for_each(plain);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(plain),
            _ => {}
        }
    }
    let mut found = BTreeMap::new();
    for node in graph.nodes_matching(&BasicQuery::items()) {
        let Some(name) = node.weight().name().clone() else {
            continue;
        };
        let mut value = serde_json::json!({
            "active": graph.active_contexts(node.id()).into_diagnostic().map(|active| format!("{active:?}"))?,
            "facts": graph.semantic_function(node.id()).into_diagnostic().map(|facts| serde_json::to_value(facts).unwrap_or_default())?,
            "contexts": graph
                .semantic_context_functions(node.id())
                .into_diagnostic()
                .map(|entries| serde_json::to_value(entries).unwrap_or_default())?,
        });
        plain(&mut value);
        found.insert(name, value);
    }
    Ok(found)
}


fn options() -> SemanticCargoOptions {
    SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit)
}

fn run(root: &Path, paths: &[PathBuf], saved: &SavedState) -> Result<BTreeMap<String, serde_json::Value>> {
    let mut session = SourceDatabase::load_saved(root, &options(), Some(saved.clone())).into_diagnostic()?;
    let graph = session.project(&CrateTarget::new("gated", root), paths).into_diagnostic()?;
    said(&graph)
}

/// Two runs of one project: from nothing, and restored after an edit that adds a gated function and one that calls it.
fn two_runs(skipping: bool, derived: bool) -> Result<[BTreeMap<String, serde_json::Value>; 2]> {
    cordial::skip_unreached_files(skipping);
    let project_dir = tempfile::tempdir().into_diagnostic()?;
    let paths = project(project_dir.path(), if derived { DERIVED } else { &[] })?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let cold = run(project_dir.path(), &paths, &saved)?;
    std::fs::write(
        project_dir.path().join("src/plain0.rs"),
        "pub fn p0() -> u8 { 0 }\npub fn q0() -> u8 { p0() }\n#[cfg(kani)]\npub fn added() -> u8 { 7 }\npub fn calls_added() -> u8 { added() }\n",
    )
    .into_diagnostic()?;
    let edited = run(project_dir.path(), &paths, &saved)?;
    Ok([cold, edited])
}

#[test]
fn reading_only_the_files_a_context_reaches_says_what_reading_them_all_says() -> Result<()> {
    cordial::init_tracing();
    for derived in [false, true] {
        let all = two_runs(false, derived)?;
        let some = two_runs(true, derived)?;
        for (step, name) in ["from nothing", "restored after an edit"].iter().enumerate() {
            assert!(all[step].len() > 10, "not vacuous: {name} found {} functions", all[step].len());
            assert_eq!(some[step], all[step], "{name}, with a cfg_attr file: {derived}: what skipping the files a context cannot change says of the functions is not what reading them all does");
        }
        // The functions a gate reaches are analysed, not left out for what is skipped.
        for name in ["by_kani", "calls_it", "uses_it", "hears", "from_the_glob", "from_the_dependency", "calls_added"] {
            assert!(some[1].contains_key(name), "{name} is analysed: {:?}", some[1].keys().collect::<Vec<_>>());
        }
        assert_eq!(some[0].contains_key("clones"), derived, "the file with the cfg_attr is there when it is asked for");
    }
    Ok(())
}

/// How many files a run skipped, and what the walk of the files it read verified.
fn skipped(skipping: bool) -> Result<(u64, u64)> {
    let (skipped_files, verified, _) = skipped_with(skipping, &[])?;
    Ok((skipped_files, verified))
}

/// The same, with files of the shapes that are asked for beside the plain ones, and the record of the run.
fn skipped_with(skipping: bool, shapes: &[(&str, &str)]) -> Result<(u64, u64, std::collections::BTreeMap<String, u64>)> {
    cordial::skip_unreached_files(skipping);
    let project_dir = tempfile::tempdir().into_diagnostic()?;
    let mut extra: Vec<(&str, &str)> = shapes.to_vec();
    let plain: Vec<(String, String)> = (2..42).map(|n| (format!("src/plain{n}.rs"), format!("pub fn p{n}() -> u8 {{ {n} }}\npub fn q{n}() -> u8 {{ p{n}() }}\n"))).collect();
    for (path, text) in &plain {
        extra.push((path.as_str(), text.as_str()));
    }
    let paths = project(project_dir.path(), &extra)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let mut session = SourceDatabase::load_saved(project_dir.path(), &options(), Some(saved)).into_diagnostic()?;
    session.project(&CrateTarget::new("gated", project_dir.path()), &paths).into_diagnostic()?;
    let store = StoreLayout::from_root(project_dir.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied().unwrap_or(0);
    Ok((
        value("semantic.contexts.skipped_files"),
        value("segment.projection_contexts_context_harvest.verified_memos"),
        metrics.values().iter().map(|(name, count)| (name.clone(), *count)).collect(),
    ))
}

#[test]
fn a_file_no_flipped_gate_reaches_is_not_read_in_the_context() -> Result<()> {
    cordial::init_tracing();
    // The record of a run adds to the one before it in the process: the run that reads every file first, and what the other adds to it.
    let (none_skipped, verified_all) = skipped(false)?;
    let (skipped_after, verified_after) = skipped(true)?;
    let (skipped_files, verified) = (skipped_after - none_skipped, verified_after - verified_all);
    // Of the files, the 42 plain ones (40 added here, 2 of the shapes) hold nothing a gate reaches.
    assert!(skipped_files >= 40, "the files that hold nothing a gate reaches are skipped: {skipped_files}");
    assert!(
        verified * 3 <= verified_all,
        "skipping them is a walk of fewer memos: {verified} against {verified_all} when every file is read"
    );
    Ok(())
}

/// A derive of a trait whose methods are known adds those methods and nothing else: the files that mention one are read, and the rest are
/// skipped. It is not a reason to read every file of every crate, which is what any `cfg_attr` on an atom of a context was (cordial has
/// dozens: serde derives, `tracing::instrument`, derives of kani's `Arbitrary`), and the skip did not fire once on cordial itself.
#[test]
fn a_known_derive_on_an_atom_of_the_context_does_not_read_every_file() -> Result<()> {
    cordial::init_tracing();
    let (skipped_files, _, record) = skipped_with(true, DERIVED)?;
    let value = |name: &str| record.get(name).copied().unwrap_or(0);
    assert_eq!(value("semantic.relevance.everything"), 0, "a derive of Clone reads the files that name its methods: {:?}", record.iter().filter(|(name, _)| name.contains("relevance")).collect::<Vec<_>>());
    assert!(skipped_files >= 40, "the files that hold nothing a gate or a derive reaches are skipped: {skipped_files}");
    Ok(())
}

/// `#![cfg_attr(feature = "in-rust-tree", feature(rustc_private))]` is at the top of every rust-analyzer crate cordial holds: it turns a compiler
/// feature on and adds no call, and the skip did not fire on cordial because a context's atoms had one.
#[test]
fn a_cfg_attr_that_turns_a_compiler_feature_on_does_not_read_every_file() -> Result<()> {
    cordial::init_tracing();
    let features: &[(&str, &str)] = &[("src/compiler_feature.rs", "#[cfg_attr(kani, feature(rustc_private))]\npub struct Plain(pub u8);\n")];
    let (skipped_files, _, record) = skipped_with(true, features)?;
    let value = |name: &str| record.get(name).copied().unwrap_or(0);
    assert_eq!(value("semantic.relevance.everything"), 0, "{:?}", record.iter().filter(|(name, _)| name.contains("relevance")).collect::<Vec<_>>());
    assert!(skipped_files >= 40, "the files nothing reaches are skipped: {skipped_files}");
    Ok(())
}

/// A derive that is not known can add anything, and every file is read.
#[test]
fn a_derive_that_is_not_known_on_an_atom_of_the_context_reads_every_file() -> Result<()> {
    cordial::init_tracing();
    let unknown: &[(&str, &str)] = &[("src/unknown.rs", "#[cfg_attr(kani, derive(SomethingNobodyKnows))]\npub struct Odd(pub u8);\n")];
    let (skipped_files, _, record) = skipped_with(true, unknown)?;
    let value = |name: &str| record.get(name).copied().unwrap_or(0);
    assert!(value("semantic.relevance.everything") >= 1, "the context that has the derive that is not known says it reads every file: {:?}", record.iter().filter(|(name, _)| name.contains("relevance")).collect::<Vec<_>>());
    assert_eq!(skipped_files, 0, "every file is read: {skipped_files}");
    Ok(())
}

/// What other code reaches of a gated module is the module's name, and not every name that is inside it: a file that says a name that
/// a gated module has inside it (the commonest are `new` and `fmt`) does not reach the module, and is not read for it.
#[test]
fn a_file_that_says_a_name_that_is_only_inside_a_gated_module_is_not_read() -> Result<()> {
    cordial::init_tracing();
    let inside: &[(&str, &str)] = &[
        ("src/modded.rs", "#[cfg(kani)]\nmod proofs {\n    pub fn name_only_inside() -> u8 { 1 }\n}\n"),
        ("src/same_name.rs", "pub fn name_only_inside() -> u8 { 2 }\npub fn uses_it() -> u8 { name_only_inside() }\n"),
    ];
    let (skipped_files, _, record) = skipped_with(true, inside)?;
    // The 40 plain files, the two of the shapes that no gate reaches, and the file that has a function of that name of its own.
    assert!(skipped_files >= 43, "{skipped_files} files skipped, of which the one with the name is one: {:?}", record.iter().filter(|(name, _)| name.contains("relevance")).collect::<Vec<_>>());
    Ok(())
}

/// Contexts that change some of the same atoms: what reaches a file in one of them reaches it in the others.
fn overlapping() -> SemanticCargoOptions {
    SemanticCargoOptions::default()
        .with_cfg_contexts(vec![
            SemanticContextKey::enabling(["kani"]),
            SemanticContextKey::enabling(["kani", "loom"]),
            SemanticContextKey::enabling(["loom"]),
            SemanticContextKey::enabling(["kani", "shuttle"]),
            SemanticContextKey::new(Vec::<String>::new(), ["kani"]),
        ])
        .with_cfg_planning(CfgPlanning::Explicit)
}

fn run_overlapping(reusing: bool) -> Result<(BTreeMap<String, serde_json::Value>, u64, u64)> {
    cordial::reuse_file_readings(reusing);
    let project_dir = tempfile::tempdir().into_diagnostic()?;
    let paths = project(project_dir.path(), DERIVED)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let store = StoreLayout::from_root(project_dir.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let before = cordial::read_run_metrics(&store);
    let mut session = SourceDatabase::load_saved(project_dir.path(), &overlapping(), Some(saved)).into_diagnostic()?;
    let graph = session.project(&CrateTarget::new("gated", project_dir.path()), &paths).into_diagnostic()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let after = cordial::read_run_metrics(&store);
    // Each context says what it did, in a row of its own: not a sum, and not sampled.
    let rows: Vec<_> = after.contexts().iter().skip(before.contexts().len()).cloned().collect();
    assert_eq!(rows.len(), overlapping().cfg_contexts().len(), "a row for each context: {rows:?}");
    assert!(rows.iter().enumerate().all(|(at, row)| *row.index() == at as u64 + 1), "in the order they were analysed: {rows:?}");
    let (read, given): (u64, u64) = rows.iter().fold((0, 0), |sum, row| (sum.0 + row.files_read(), sum.1 + row.files_given()));
    tracing::info!(target: "cordial::specimen", reusing, rows = ?rows.iter().map(|row| (row.context().as_str(), *row.reached_files(), *row.files_read(), *row.files_given(), *row.readings_kept(), *row.verified_memos(), *row.executed())).collect::<Vec<_>>(), "what each context did: (context, reached, read, given, kept, verified, executed)");
    if reusing {
        assert!(rows.iter().skip(1).any(|row| *row.files_given() > 0), "a later context is given a reading: {rows:?}");
        assert!(rows.windows(2).all(|pair| pair[1].readings_kept() >= pair[0].readings_kept()), "the readings kept only grow: {rows:?}");
    }
    Ok((said(&graph)?, read, given))
}

#[test]
fn a_file_read_in_one_context_is_given_to_the_contexts_that_change_the_same_of_what_reaches_it() -> Result<()> {
    cordial::init_tracing();
    let (alone, read_alone, reused_alone) = run_overlapping(false)?;
    let (shared, read, reused) = run_overlapping(true)?;
    cordial::reuse_file_readings(true);
    assert!(alone.len() > 10, "not vacuous: {} functions", alone.len());
    assert_eq!(shared, alone, "what the contexts say of the functions when a reading is given to the others is what reading each says");
    assert_eq!(reused_alone, 0, "no reading is given when every context reads");
    assert!(reused > 0, "a reading is given: {reused} of {}", read + reused);
    assert!(read < read_alone, "fewer files are read: {read} against {read_alone}");
    Ok(())
}
