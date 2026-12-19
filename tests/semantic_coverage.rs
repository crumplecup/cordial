//! Native coverage follows contributors independently of scalar facts, including
//! across edits, saved databases, cfg projections, and process result stores.

#[path = "support/semantic_metrics.rs"]
mod semantic_metrics;

use std::path::{Path, PathBuf};

use cordial::{
    CfgPlanning, CrateIr, CrateTarget, IrView, SavedState, SemanticCargoOptions,
    SemanticContextKey, SemanticFunction, SemanticGapReason, SourceDatabase,
};
use miette::{IntoDiagnostic, Result};
use tracing_subscriber::prelude::*;

const LIBRARY: &str = "\
pub mod leaf;
pub fn left() { leaf::leaf(); }
pub fn right() { leaf::leaf(); }
pub fn root() { left(); right(); }
pub fn recursive() { recursive(); leaf::leaf(); }
pub fn complete() {}
pub fn separate() { let _ = || {}; }
pub fn two() { leaf::leaf(); separate(); }
pub struct Envelope<T>(T);
pub struct Fault;
pub fn typed() -> Result<Envelope<u32>, Envelope<Fault>> { loop {} }
pub fn base() -> Fault { loop {} }
#[cfg(kani)]
pub fn proof() { leaf::leaf(); }
";
const CLOSURE: &str = "pub fn leaf() { let _ = || {}; }\n";
const NESTED: &str = "pub fn leaf() { fn inner() {}  }\n";
const COMPLETE: &str = "pub fn leaf() {                }\n";

fn specimen() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='coverage'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    std::fs::write(root.path().join("src/leaf.rs"), CLOSURE).into_diagnostic()?;
    Ok(root)
}

fn paths(root: &Path) -> [PathBuf; 2] {
    [root.join("src/lib.rs"), root.join("src/leaf.rs")]
}

fn options() -> SemanticCargoOptions {
    SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit)
}

fn project(session: &mut SourceDatabase, root: &Path) -> Result<CrateIr> {
    session
        .project(&CrateTarget::new("coverage", root), &paths(root))
        .into_diagnostic()
}

fn function(graph: &CrateIr, label: &str) -> Result<SemanticFunction> {
    for node in graph.nodes_matching(&cordial::BasicQuery::items()) {
        if node.weight().name().as_deref() == Some(label) {
            return graph
                .semantic_function(node.id())
                .into_diagnostic()?
                .ok_or_else(|| miette::miette!("{label} has no semantic facts"));
        }
    }
    Err(miette::miette!("{label} is absent"))
}

fn assert_gap(graph: &CrateIr, label: &str, reason: SemanticGapReason) -> Result<()> {
    let owner = *function(graph, "leaf")?.definition();
    let facts = function(graph, label)?;
    let coverage = facts
        .coverage()
        .as_ref()
        .expect("analysis supplies coverage");
    assert!(*facts.incomplete());
    assert_eq!(coverage.gaps().len(), 1, "{label}: {coverage:?}");
    assert_eq!(coverage.gaps()[0].function(), owner);
    assert_eq!(coverage.gaps()[0].reason(), reason);
    Ok(())
}

#[test]
fn gaps_follow_diamonds_and_cycles_and_change_without_scalar_changes() -> Result<()> {
    cordial::init_tracing();
    let metrics = semantic_metrics::QueryMetrics::default();
    let _subscriber =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(metrics.clone()));
    let root = specimen()?;
    let mut session =
        SourceDatabase::load_saved(root.path(), &options(), None).into_diagnostic()?;
    let first = project(&mut session, root.path())?;
    for name in ["leaf", "left", "right", "root", "recursive"] {
        assert_gap(&first, name, SemanticGapReason::Closure)?;
    }
    let complete = function(&first, "complete")?;
    let mut older = serde_json::to_value(&complete).into_diagnostic()?;
    older
        .as_object_mut()
        .expect("function object")
        .remove("coverage");
    let older: SemanticFunction = serde_json::from_value(older).into_diagnostic()?;
    assert!(
        older.coverage().is_none(),
        "older evidence has unknown coverage"
    );
    assert!(!*complete.incomplete());
    assert!(
        complete
            .coverage()
            .as_ref()
            .expect("coverage")
            .is_complete()
    );
    let two = function(&first, "two")?;
    let gaps = two.coverage().as_ref().expect("coverage").gaps();
    assert_eq!(
        gaps.len(),
        2,
        "equal reasons from distinct producers remain distinct"
    );
    assert_ne!(gaps[0].function(), gaps[1].function());
    assert!(
        gaps.iter()
            .all(|gap| gap.reason() == SemanticGapReason::Closure)
    );
    let before = metrics.snapshot();
    project(&mut session, root.path())?;
    assert_eq!(
        metrics.snapshot(),
        before,
        "a warm projection executes no queries"
    );

    assert_eq!(
        CLOSURE.len(),
        NESTED.len(),
        "edit preserves source coordinates"
    );
    session
        .change_file(&paths(root.path())[1], NESTED.into())
        .into_diagnostic()?;
    let changed = project(&mut session, root.path())?;
    for name in ["leaf", "left", "right", "root", "recursive"] {
        assert_gap(&changed, name, SemanticGapReason::NestedFunction)?;
        let mut was = serde_json::to_value(function(&first, name)?).into_diagnostic()?;
        let mut now = serde_json::to_value(function(&changed, name)?).into_diagnostic()?;
        was.as_object_mut()
            .expect("function object")
            .remove("coverage");
        now.as_object_mut()
            .expect("function object")
            .remove("coverage");
        assert_eq!(was, now, "only the coverage lane changes for {name}");
    }
    let after = metrics.snapshot();
    assert!(after["direct:leaf"] > before["direct:leaf"]);
    // Replacing a closure with a nested declaration changes RA's callee data,
    // so direct callers may recheck their contracts. Their scalar results stay
    // equal; reachable queries must reuse those results while coverage changes.
    for name in [
        "leaf",
        "left",
        "right",
        "root",
        "recursive",
        "complete",
        "separate",
        "two",
    ] {
        let key = format!("reachable:{name}");
        assert_eq!(
            after.get(&key),
            before.get(&key),
            "scalar query {key} stays reusable"
        );
    }
    for name in ["root", "complete", "separate"] {
        let key = format!("direct:{name}");
        assert_eq!(
            after.get(&key),
            before.get(&key),
            "unaffected query {key} stays reusable"
        );
    }

    session
        .change_file(&paths(root.path())[1], COMPLETE.into())
        .into_diagnostic()?;
    let cleared = project(&mut session, root.path())?;
    for name in ["leaf", "left", "right", "root", "recursive"] {
        let facts = function(&cleared, name)?;
        assert!(!*facts.incomplete(), "{name}");
        assert!(
            facts.coverage().as_ref().expect("coverage").is_complete(),
            "{name}"
        );
    }
    let cleared_metrics = metrics.snapshot();
    for name in ["leaf", "left", "right", "root", "recursive"] {
        let key = format!("reachable:{name}");
        assert_eq!(
            cleared_metrics.get(&key),
            after.get(&key),
            "clearing coverage gaps does not invalidate scalar query {key}"
        );
    }
    Ok(())
}

#[test]
fn saved_contributions_and_cfg_owners_match_the_current_graph() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    let context = SemanticContextKey::enabling(["kani"]);
    let options = options().with_cfg_contexts(vec![context.clone()]);
    let run = || -> Result<(bool, CrateIr)> {
        let mut session = SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?;
        let restored = session.restored();
        Ok((restored, project(&mut session, root.path())?))
    };
    let (restored, first) = run()?;
    assert!(!restored);
    let (restored, second) = run()?;
    assert!(restored, "native saved state is actually restored");
    assert_eq!(function(&first, "root")?, function(&second, "root")?);
    assert_gap(&second, "root", SemanticGapReason::Closure)?;
    let owner = *function(&second, "leaf")?.definition();
    let proof = second
        .nodes_matching(&cordial::BasicQuery::items())
        .into_iter()
        .find(|node| node.weight().name().as_deref() == Some("proof"))
        .expect("context-only proof node");
    let contexts = second
        .semantic_context_functions(proof.id())
        .into_diagnostic()?;
    let facts = contexts
        .iter()
        .find(|entry| entry.context() == &context)
        .expect("kani evidence")
        .function();
    let coverage = facts.coverage().as_ref().expect("context coverage");
    assert_eq!(coverage.gaps().len(), 1);
    assert_eq!(
        coverage.gaps()[0].function(),
        owner,
        "cfg identity maps include gap owners"
    );
    assert_eq!(coverage.gaps()[0].reason(), SemanticGapReason::Closure);
    std::fs::write(paths(root.path())[1].clone(), COMPLETE).into_diagnostic()?;
    let (restored, cleared) = run()?;
    assert!(restored);
    let root = function(&cleared, "root")?;
    assert!(!*root.incomplete());
    assert!(
        root.coverage()
            .as_ref()
            .expect("restored coverage")
            .is_complete()
    );
    Ok(())
}

#[test]
fn result_store_replays_coverage_in_a_fresh_process() -> Result<()> {
    let root = specimen()?;
    let mut previous: Option<PathBuf> = None;
    for (index, phase) in [
        "write", "scalar-flags", "identity-only", "legacy", "read", "untagged", "read",
        "split", "read", "flat", "read",
    ]
    .into_iter()
    .enumerate()
    {
        let path = root.path().join(format!("results-{index}.redb"));
        // Carry only evidence: a completed projection would otherwise answer
        // from its graph checkpoint without exercising contribution replay.
        if let Some(previous) = &previous {
            let earlier = cordial::ResultStore::open(previous).into_diagnostic()?;
            let store = cordial::ResultStore::open(&path).into_diagnostic()?;
            for name in earlier.names(cordial::EVIDENCE) {
                store.put(
                    cordial::EVIDENCE,
                    &name,
                    &earlier
                        .get(cordial::EVIDENCE, &name)
                        .expect("listed evidence"),
                );
            }
            if phase == "scalar-flags" {
                rewrite_store(&store, StoreRewrite::ScalarFlags)?;
            } else if phase == "legacy" {
                rewrite_store(&store, StoreRewrite::ScalarOnly)?;
            } else if phase == "untagged" {
                rewrite_store(&store, StoreRewrite::UntaggedCalls)?;
            } else if phase == "split" {
                rewrite_store(&store, StoreRewrite::SplitCalls)?;
            } else if phase == "flat" {
                rewrite_store(&store, StoreRewrite::FlatTypes)?;
            }
            store.flush();
        }
        let output = std::process::Command::new(std::env::current_exe().into_diagnostic()?)
            .args(["--exact", "coverage_store_child", "--nocapture"])
            .env("CORDIAL_COVERAGE_SPECIMEN", root.path())
            .env("CORDIAL_COVERAGE_PHASE", phase)
            .env("CORDIAL_COVERAGE_STORE", &path)
            .output()
            .into_diagnostic()?;
        assert!(
            output.status.success(),
            "{phase}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        previous = Some(path);
    }
    Ok(())
}

type StoredEvidence = (
    u32,
    Option<SemanticFunction>,
    Vec<cordial::SemanticGap>,
    std::collections::BTreeMap<u64, String>,
);

#[derive(Clone, Copy)]
enum StoreRewrite {
    ScalarFlags,
    RemapIdentities,
    ScalarOnly,
    UntaggedCalls,
    SplitCalls,
    FlatTypes,
}

/// Change gap and target IDs so replay must use the portable dictionary, and
/// withhold callee descriptions without losing targets. Also exercise old formats.
fn rewrite_store(store: &cordial::ResultStore, rewrite: StoreRewrite) -> Result<()> {
    for name in store.names(cordial::EVIDENCE) {
        let bytes = store.get(cordial::EVIDENCE, &name).expect("listed payload");
        let (version, facts, gaps, mut identities): StoredEvidence =
            rmp_serde::from_slice(&bytes).into_diagnostic()?;
        let bytes = if matches!(rewrite, StoreRewrite::ScalarFlags) {
            let mut facts = serde_json::to_value(facts).into_diagnostic()?;
            if !facts.is_null() {
                // Old scalar flags can disagree with the native contributions.
                // Both complete and incomplete functions must use the latter.
                facts["incomplete"] = serde_json::json!(gaps.is_empty());
            }
            rmp_serde::to_vec(&(version, facts, gaps, identities)).into_diagnostic()?
        } else if matches!(rewrite, StoreRewrite::ScalarOnly) {
            rmp_serde::to_vec(&(facts, identities)).into_diagnostic()?
        } else if matches!(rewrite, StoreRewrite::UntaggedCalls) {
            let mut untagged = serde_json::to_value(facts).into_diagnostic()?;
            if let Some(calls) = untagged.get_mut("calls").and_then(serde_json::Value::as_array_mut) {
                for call in calls {
                    let range = call["origin"]["Written"].clone();
                    call.as_object_mut().expect("call object").remove("origin");
                    call["range"] = range;
                }
            }
            rmp_serde::to_vec(&(1_u32, untagged, gaps, identities)).into_diagnostic()?
        } else if matches!(rewrite, StoreRewrite::SplitCalls) {
            let mut split = serde_json::to_value(facts).into_diagnostic()?;
            if let Some(calls) = split.get_mut("calls").and_then(serde_json::Value::as_array_mut) {
                for call in calls {
                    let resolution = call
                        .as_object_mut()
                        .expect("call object")
                        .remove("resolution")
                        .expect("resolution");
                    let function = resolution
                        .get("Function")
                        .or_else(|| resolution.get("FunctionWithoutCallee"));
                    if let Some(function) = function {
                        call["target"] = serde_json::json!({"Function": function["definition"]});
                        call["output"] = function["output"].clone();
                        call["callee"] = function
                            .get("callee")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                    } else if let Some(other) = resolution.get("OtherCallable") {
                        call["target"] = serde_json::json!("OtherCallable");
                        call["output"] = other["output"].clone();
                        call["callee"] = serde_json::Value::Null;
                    } else {
                        call["target"] = serde_json::json!("Unresolved");
                        call["output"] = serde_json::json!("Unavailable");
                        call["callee"] = serde_json::Value::Null;
                    }
                }
            }
            rmp_serde::to_vec(&(2_u32, split, gaps, identities)).into_diagnostic()?
        } else if matches!(rewrite, StoreRewrite::FlatTypes) {
            let mut facts = serde_json::to_value(facts).into_diagnostic()?;
            rewrite_types(&mut facts, &mut identities, true);
            rmp_serde::to_vec(&(3_u32, facts, gaps, identities)).into_diagnostic()?
        } else {
            let mut facts = serde_json::to_value(facts).into_diagnostic()?;
            rewrite_types(&mut facts, &mut identities, false);
            if let Some(calls) = facts.get_mut("calls").and_then(serde_json::Value::as_array_mut) {
                for call in calls {
                    let resolution = &mut call["resolution"];
                    let Some(function) = resolution.get_mut("Function") else {
                        continue;
                    };
                    let was = function["definition"].as_u64().expect("function identity");
                    let alias = was + (1_u64 << 32);
                    identities.insert(alias, identities[&was].clone());
                    function["definition"] = serde_json::json!(alias);
                    function
                        .as_object_mut()
                        .expect("function evidence")
                        .remove("callee");
                    *resolution = serde_json::json!({"FunctionWithoutCallee": function.take()});
                }
            }
            let facts: Option<SemanticFunction> = serde_json::from_value(facts).into_diagnostic()?;
            let mut remapped = Vec::new();
            for gap in gaps {
                let mut value = serde_json::to_value(gap).into_diagnostic()?;
                let was = value["function"].as_u64().expect("serialized identity");
                let alias = was + (1_u64 << 32);
                identities.insert(alias, identities[&was].clone());
                value["function"] = serde_json::json!(alias);
                remapped
                    .push(serde_json::from_value::<cordial::SemanticGap>(value).into_diagnostic()?);
            }
            rmp_serde::to_vec(&(version, facts, remapped, identities)).into_diagnostic()?
        };
        store.put(cordial::EVIDENCE, &name, &bytes);
    }
    Ok(())
}

/// Force nested type identities through the portable dictionary, or reproduce
/// the older projection that discarded all generic arguments.
fn rewrite_types(
    value: &mut serde_json::Value,
    identities: &mut std::collections::BTreeMap<u64, String>,
    flatten: bool,
) {
    if let Some(adt) = value.get_mut("Adt") {
        if flatten {
            let arguments = adt
                .as_object_mut()
                .expect("ADT")
                .remove("arguments")
                .expect("arguments");
            if !arguments.as_array().expect("type arguments").is_empty() {
                *value = serde_json::json!("Unsupported");
            }
            return;
        }
        let was = adt["definition"].as_u64().expect("type identity");
        let alias = was + (1_u64 << 32);
        identities.insert(alias, identities[&was].clone());
        adt["definition"] = serde_json::json!(alias);
    }
    match value {
        serde_json::Value::Object(fields) => {
            for value in fields.values_mut() {
                rewrite_types(value, identities, flatten);
            }
        }
        serde_json::Value::Array(elements) => {
            for value in elements {
                rewrite_types(value, identities, flatten);
            }
        }
        _ => {}
    }
}

/// A subprocess keeps the process-global result store isolated from other tests.
#[test]
fn coverage_store_child() -> Result<()> {
    let Some(root) = std::env::var_os("CORDIAL_COVERAGE_SPECIMEN") else {
        return Ok(());
    };
    cordial::init_tracing();
    let root = PathBuf::from(root);
    let metrics = semantic_metrics::QueryMetrics::default();
    let _subscriber =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(metrics.clone()));
    let path = PathBuf::from(std::env::var_os("CORDIAL_COVERAGE_STORE").expect("store path"));
    let store = std::sync::Arc::new(cordial::ResultStore::open(&path).into_diagnostic()?);
    cordial::install_result_store(Some(store.clone()));
    let mut session = SourceDatabase::load_saved(&root, &options(), None).into_diagnostic()?;
    let graph = project(&mut session, &root)?;
    for name in ["leaf", "left", "right", "root", "recursive"] {
        assert_gap(&graph, name, SemanticGapReason::Closure)?;
    }
    assert!(!*function(&graph, "complete")?.incomplete());
    let left = function(&graph, "left")?;
    let typed = function(&graph, "typed")?;
    let cordial::SemanticReturnContract::Result { success, error, .. } = typed.output()
    else {
        panic!("typed alias contract: {:?}", typed.output());
    };
    let cordial::SemanticType::Adt {
        arguments: success,
        ..
    } = success else {
        panic!("generic success: {success:?}");
    };
    assert_eq!(success, &[cordial::SemanticType::Scalar("u32".into())]);
    let cordial::SemanticType::Adt {
        arguments: error, ..
    } = error else {
        panic!("generic error: {error:?}");
    };
    assert_eq!(error.len(), 1);
    assert_eq!(
        function(&graph, "base")?.output(),
        &cordial::SemanticReturnContract::Other(error[0].clone()),
        "nested type identities must be remapped into the current database"
    );
    let range = left.calls()[0]
        .origin()
        .written_range()
        .expect("replayed written call");
    assert_eq!(&LIBRARY[range.start()..range.end()], "leaf::leaf()");
    let counts = metrics.snapshot();
    let phase = std::env::var("CORDIAL_COVERAGE_PHASE");
    if matches!(phase.as_deref(), Ok("read" | "identity-only" | "scalar-flags")) {
        assert!(
            !counts
                .keys()
                .any(|key| key.starts_with("direct:") || key.starts_with("reachable:")),
            "the second process replays contributions without recomputing functions: {counts:?}"
        );
    } else {
        assert!(
            counts.contains_key("direct:leaf"),
            "the first process computed evidence"
        );
    }
    let leaf = function(&graph, "leaf")?;
    assert_eq!(
        left.calls()[0].target(),
        cordial::SemanticCallTarget::Function(*leaf.definition())
    );
    let named_node = |name| {
        graph
            .nodes_matching(&cordial::BasicQuery::items())
            .into_iter()
            .find(|node| node.weight().name().as_deref() == Some(name))
            .expect("function node")
            .id()
    };
    assert_eq!(
        graph.children(named_node("left"), cordial::EdgeKind::Calls),
        [named_node("leaf")]
    );
    if phase.as_deref() == Ok("identity-only") {
        assert!(matches!(
            left.calls()[0].resolution(),
            cordial::SemanticCallResolution::FunctionWithoutCallee { .. }
        ));
        assert!(left.calls()[0].callee().is_none());
    }
    if phase.as_deref() == Ok("write") {
        rewrite_store(&store, StoreRewrite::RemapIdentities)?;
    }
    cordial::flush_current();
    cordial::install_result_store(None);
    Ok(())
}

#[test]
fn accumulator_read_errors_keep_the_native_source_chain() {
    use std::error::Error;
    let native = salsa::AccumulatorReadError::Decode {
        accumulator: "CoverageGap",
        source: rmp_serde::decode::Error::InvalidMarkerRead(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "coverage payload unreadable",
        )),
        location: std::panic::Location::caller(),
    };
    let location = native.location();
    let error = cordial::CordialError::from(native);
    let native = error.source().expect("native source");
    assert!(native.is::<salsa::AccumulatorReadError>());
    assert!(std::ptr::eq(
        native
            .downcast_ref::<salsa::AccumulatorReadError>()
            .expect("native error")
            .location(),
        location
    ));
    let codec = native.source().expect("codec source");
    assert!(codec.is::<rmp_serde::decode::Error>());
    assert_eq!(
        codec
            .source()
            .expect("I/O source")
            .downcast_ref::<std::io::Error>()
            .expect("original I/O error")
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
}
