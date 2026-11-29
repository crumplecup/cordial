//! Certifying a flip changes nothing a run says.
//!
//! A flip writes the cfg of the local crates, and what it could not have reached is shown unchanged without running a query (`salsa::certify`,
//! proved against salsa's own verification over random programs in `salsa_certify`). Cordial's own dependencies are cells, keyed names and
//! tracked fields that a flip changes as it goes, which are the kinds a program of that test only models. So the proof here is of the whole:
//! the same project analysed with the flips certified and with them not says the same of every function, cold, restored, and restored
//! after an edit.

use std::collections::BTreeMap;
use std::path::Path;

use cordial::{BasicQuery, CfgPlanning, CrateIr, CrateTarget, IrView, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};

/// Gated functions in several shapes: one that only `kani` has, one that only its absence has, a call across them, a macro that makes
/// a function, a derive, and a function that reads no atom.
const LIBRARY: &str = "\
macro_rules! made { ($name:ident) => { pub fn $name() -> u8 { 1 } }; }
made!(from_a_macro);

#[derive(Debug, Clone)]
pub struct Shape(pub u8);

pub fn ordinary() -> u8 { from_a_macro() }

pub fn calls_the_gated() -> u8 {
    #[cfg(kani)]
    { return harness(); }
    #[allow(unreachable_code)]
    ordinary()
}

#[cfg(kani)]
pub fn harness() -> u8 { ordinary() }

#[cfg(not(kani))]
pub fn unless_kani() -> u8 { Shape(2).clone().0 }

pub fn independent() -> u8 { 3 }
";

fn project(root: &Path) -> Result<tempfile::TempDir> {
    std::fs::create_dir_all(root.join("src")).into_diagnostic()?;
    std::fs::write(root.join("Cargo.toml"), "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
        .into_diagnostic()?;
    std::fs::write(root.join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    tempfile::tempdir().into_diagnostic()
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

fn run(root: &Path, saved: &SavedState) -> Result<BTreeMap<String, serde_json::Value>> {
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    let graph = session.project(&CrateTarget::new("gated", root), &[root.join("src/lib.rs")]).into_diagnostic()?;
    said(&graph)
}

/// Three runs of one project: from nothing, restored with nothing changed, and restored after an edit that adds a gated function and one that
/// calls it.
fn three_runs(certified: bool) -> Result<[BTreeMap<String, serde_json::Value>; 3]> {
    cordial::certify_flips(certified);
    let project_dir = tempfile::tempdir().into_diagnostic()?;
    let _ = project(project_dir.path())?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let cold = run(project_dir.path(), &saved)?;
    let restored = run(project_dir.path(), &saved)?;
    std::fs::write(
        project_dir.path().join("src/lib.rs"),
        format!("{LIBRARY}\n#[cfg(kani)]\npub fn second_harness() -> u8 {{ harness() }}\n\npub fn calls_the_second() -> u8 {{\n    #[cfg(kani)]\n    {{ return second_harness(); }}\n    #[allow(unreachable_code)]\n    independent()\n}}\n"),
    )
    .into_diagnostic()?;
    let edited = run(project_dir.path(), &saved)?;
    Ok([cold, restored, edited])
}

#[test]
fn a_certified_flip_gives_the_analysis_a_flip_that_is_not_certified_does() -> Result<()> {
    cordial::init_tracing();
    let without = three_runs(false)?;
    let with = three_runs(true)?;
    for (step, name) in ["from nothing", "restored", "restored after an edit"].iter().enumerate() {
        assert!(!without[step].is_empty(), "not vacuous: {name} found functions");
        assert_eq!(
            with[step], without[step],
            "{name}: what a certified flip says of the functions is not what an uncertified one does"
        );
    }
    // And the edit is seen, so that agreeing is not both saying what the project was.
    assert!(with[2].contains_key("second_harness"), "the edit's gated function is analysed: {:?}", with[2].keys().collect::<Vec<_>>());
    Ok(())
}
