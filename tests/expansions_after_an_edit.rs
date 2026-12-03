//! What the run after an edit expands again, of what the edit did not touch.
//!
//! After one added constant amenable's run parsed 10,382 macro expansions in its leaf pass, which reads the integration test targets under `test`, and 22,562 in its contexts.
//! The measure is the growth: the same edit with more macro calls that the edit does not touch.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A library with a macro it exports and one module, and an integration test that calls the macro `calls` times and the library once.
fn workspace(calls: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: String| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n".to_owned())?;
    write("src/lib.rs", "#[macro_export]\nmacro_rules! make { ($n:ident) => { fn $n() -> u32 { 1 } }; }\npub mod m0;\npub mod unread;\n#[cfg(kani)]\npub fn harness() {}\n".to_owned())?;
    write("src/m0.rs", "pub fn f0() -> u32 { 1 }\n".to_owned())?;
    write("src/unread.rs", "pub fn nothing_reads() -> u32 { 2 }\n".to_owned())?;
    let mut test = String::new();
    for call in 0..calls {
        test.push_str(&format!("host::make!(made{call});\n"));
    }
    test.push_str("#[test]\nfn uses() { assert_eq!(made0(), host::m0::f0()); }\n");
    write("tests/it.rs", test)?;
    Ok(root)
}

/// What the run after a constant added to `edited` executed, by region and query.
fn executed_by_the_run_after(calls: usize, edited: Option<&str>, contexts: Vec<SemanticContextKey>) -> Result<BTreeMap<String, u64>> {
    cordial::init_tracing();
    let root = workspace(calls)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(contexts)
        .with_cfg_planning(CfgPlanning::Explicit);
    let paths: Vec<PathBuf> = ["src/lib.rs", "src/m0.rs", "src/unread.rs", "tests/it.rs"].iter().map(|path| root.path().join(path)).collect();
    let run = || -> Result<()> {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()
            .map(|_| ())
    };
    run()?;
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    let executed = || -> Result<BTreeMap<String, u64>> {
        cordial::write_run_metrics(&store).into_diagnostic()?;
        Ok(cordial::read_run_metrics(&store)
            .values()
            .iter()
            .filter(|(name, _)| name.starts_with("segment_executed.") && name.ends_with(".executions"))
            .map(|(name, count)| (name.trim_start_matches("segment_executed.").trim_end_matches(".executions").to_owned(), *count))
            .collect())
    };
    let before = executed()?;
    tracing::info!(target: "cordial::specimen", calls, ?edited, "the edit is made and the run after it begins");
    if let Some(edited) = edited {
        let path = root.path().join(edited);
        let mut text = std::fs::read_to_string(&path).into_diagnostic()?;
        text.push_str("pub const EDIT: u32 = 1;\n");
        std::fs::write(&path, text).into_diagnostic()?;
    }
    run()?;
    Ok(executed()?.into_iter().map(|(name, count)| (name.clone(), count - before.get(&name).copied().unwrap_or(0))).filter(|(_, count)| *count > 0).collect())
}

fn assert_nothing_is_expanded_again(edited: Option<&str>, contexts: Vec<SemanticContextKey>) -> Result<()> {
    let (few, many) = (executed_by_the_run_after(6, edited, contexts.clone())?, executed_by_the_run_after(30, edited, contexts)?);
    let grew: Vec<(String, u64)> = many.iter().filter_map(|(name, count)| count.checked_sub(few.get(name).copied().unwrap_or(0)).filter(|by| *by > 0).map(|by| (name.clone(), by))).collect();
    tracing::info!(target: "cordial::specimen", ?edited, ?grew, "what the run after the edit executed more of over 30 calls than over 6");
    assert!(!few.is_empty(), "not vacuous: the run after the edit executes something");
    let expanded: Vec<&(String, u64)> = grew.iter().filter(|(name, _)| ["parse_macro_expansion", "expand_pure_macro", "macro_arg"].iter().any(|query| name.contains(query))).collect();
    assert!(expanded.is_empty(), "calls the edit of {edited:?} did not touch are expanded again: {expanded:?}");
    Ok(())
}

#[test]
fn an_edit_of_a_module_a_test_target_does_not_read_expands_nothing_for_each_macro_call_in_it() -> Result<()> {
    assert_nothing_is_expanded_again(Some("src/unread.rs"), vec![SemanticContextKey::enabling(["kani"])])
}

#[test]
fn an_edit_of_a_module_a_test_target_reads_expands_nothing_for_each_macro_call_in_it() -> Result<()> {
    assert_nothing_is_expanded_again(Some("src/m0.rs"), vec![SemanticContextKey::enabling(["kani"])])
}

#[test]
fn a_run_that_changes_nothing_expands_nothing_for_each_macro_call_in_a_test_target() -> Result<()> {
    assert_nothing_is_expanded_again(None, vec![SemanticContextKey::enabling(["kani"])])
}

#[test]
fn an_edit_with_no_cfg_context_expands_nothing_for_each_macro_call_in_a_test_target() -> Result<()> {
    assert_nothing_is_expanded_again(Some("src/unread.rs"), vec![])
}
