//! A save after a small edit loses a chunk only for a memo in it that changed.
//!
//! A restored run of cordial on itself, after one constant was added, encoded 84% of its chunks again (14 s) and found them the bytes the last state
//! had. A chunk is taken from the last state when every memo in it is as the state held it, so one that ran again costs the chunk it is in, and
//! the cost of the save follows how many memos are not as the state had them and how large a chunk is. This says that nothing else costs a chunk.

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SourceDatabase, StoreLayout};
use miette::{IntoDiagnostic, Result};

const FILES: usize = 40;

fn workspace() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(root.path().join("Cargo.toml"), "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
        .into_diagnostic()?;
    let mut library = String::new();
    for file in 0..FILES {
        library.push_str(&format!("pub mod m{file};\n"));
        std::fs::write(root.path().join(format!("src/m{file}.rs")), format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"))
            .into_diagnostic()?;
    }
    std::fs::write(root.path().join("src/lib.rs"), library).into_diagnostic()?;
    Ok(root)
}

fn run(root: &std::path::Path, saved: &SavedState) -> Result<()> {
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let mut paths = vec![root.join("src/lib.rs")];
    paths.extend((0..FILES).map(|file| root.join(format!("src/m{file}.rs"))));
    let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    session.project(&CrateTarget::new("gated", root), &paths).into_diagnostic()?;
    Ok(())
}

#[test]
fn a_save_after_an_edit_to_one_file_loses_a_chunk_only_for_a_memo_that_changed() -> Result<()> {
    cordial::init_tracing();
    let root = workspace()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    run(root.path(), &saved)?;
    // The record of a run adds to the one before it in the process: what the first run counted is taken from what both did.
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let first = cordial::read_run_metrics(&store);
    std::fs::write(root.path().join("src/m0.rs"), "pub fn f0() { let _edited = 1; }\npub fn g0() { f0(); }\n").into_diagnostic()?;
    run(root.path(), &saved)?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let both = cordial::read_run_metrics(&store);
    let counted = |name: &str| both.values().get(name).copied().unwrap_or(0).saturating_sub(first.values().get(name).copied().unwrap_or(0));
    let get = |query: &str, field: &str| counted(&format!("persistence.{query}.{field}"));

    // For each query, the chunks planned from the last state and not taken are no more than the memos that ran again or were otherwise not
    // as the state had them.
    let mut extra = Vec::new();
    for name in both.values().keys() {
        let planned = counted(name);
        let Some(query) = name.strip_prefix("persistence.").and_then(|rest| rest.strip_suffix(".planned_chunks")) else {
            continue;
        };
        let lost = planned.saturating_sub(get(query, "reused_chunks"));
        let changed = get(query, "not_clean_in_memory") + get(query, "not_clean_other");
        if lost > changed {
            extra.push(format!("{query}: {lost} chunks lost for {changed} memos not as the state had them"));
        }
    }
    assert!(extra.is_empty(), "chunks were lost for nothing that changed: {extra:?}");

    // Not vacuous: something was edited, so something ran again, and something else was taken as it was.
    let sum = |field: &str| -> u64 {
        both.values().keys().filter(|name| name.starts_with("persistence.") && name.ends_with(field)).map(|name| counted(name)).sum()
    };
    assert!(sum(".not_clean_in_memory") > 0, "the edit made a memo run again");
    assert!(sum(".clean_memos") > 0, "and other memos were as the state had them");
    Ok(())
}
