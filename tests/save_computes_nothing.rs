//! A save stores what the run has, and calculates nothing.
//!
//! Before a state is saved its persisted memos are verified, and what is out of date is run again, with what it reads that is not saved: after one added constant amenable's save
//! parsed 56,474 macro expansions. What the run did not ask for is not the save's to make.

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::PathBuf;

/// A crate of `files` modules, each with a function that calls a macro and one the context leaves uninstrumented, a macro the root defines, and a module only the context declares.
fn workspace(files: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: String| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n".to_owned())?;
    let mut library = String::from("#[macro_export]\nmacro_rules! make { ($n:ident) => { pub fn $n() -> u32 { 1 } }; }\n#[cfg(kani)]\npub mod proofs;\n");
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        let only: String = (0..6).map(|call| format!("#[cfg(kani)]\ncrate::make!(only{file}_{call});\n")).collect();
        write(&format!("src/m{file}.rs"), format!("crate::make!(made{file});\n#[cfg_attr(not(kani), inline)]\npub fn f{file}() -> u32 {{ made{file}() }}\n{only}"))?;
    }
    write("src/proofs.rs", "crate::make!(proof);\npub fn proves() -> u32 { proof() + crate::m0::f0() }\n".to_owned())?;
    write("src/lib.rs", library)?;
    Ok(root)
}

/// What the saves of the run after an added constant in `edited` executed, by the region of the save that verified.
fn executed_by_the_saves_after_an_edit(edited: &str) -> Result<std::collections::BTreeMap<String, u64>> {
    cordial::init_tracing();
    let files = 8;
    let root = workspace(files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved: SavedState = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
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
    let verified = || -> Result<std::collections::BTreeMap<String, u64>> {
        cordial::write_run_metrics(&store).into_diagnostic()?;
        Ok(cordial::read_run_metrics(&store)
            .values()
            .iter()
            .filter(|(name, _)| (name.starts_with("segment.") && name.contains("verify_persisted") && (name.ends_with(".queries") || name.ends_with(".events"))) || (name.starts_with("segment_executed.projection_save") && name.ends_with(".executions")))
            .map(|(name, count)| (name.clone(), *count))
            .collect())
    };
    let before = verified()?;
    let path = root.path().join(edited);
    let mut text = std::fs::read_to_string(&path).into_diagnostic()?;
    text.push_str("\npub const EDIT: u32 = 1;\n");
    std::fs::write(&path, text).into_diagnostic()?;
    run()?;
    Ok(verified()?.into_iter().map(|(name, count)| (name.clone(), count - before.get(&name).copied().unwrap_or(0))).collect())
}

fn assert_the_saves_execute_nothing(edited: &str) -> Result<()> {
    let said = executed_by_the_saves_after_an_edit(edited)?;
    tracing::info!(target: "cordial::specimen", edited, ?said, "what the verification before the saves of the run after an edit executed");
    assert!(said.get("segment.projection_save_after_flips_verify_persisted.events").is_some_and(|count| *count > 0), "not vacuous: the run after the edit saves after its flips, and verifies before it does: {said:?}");
    let executed: u64 = said.iter().filter(|(name, _)| name.starts_with("segment.") && name.ends_with(".queries")).map(|(_, count)| *count).sum();
    assert_eq!(executed, 0, "a save calculates nothing, and the saves after an edit of {edited} executed {executed} queries: {said:?}");
    Ok(())
}

#[test]
fn a_save_after_an_edit_of_a_module_calculates_nothing() -> Result<()> {
    assert_the_saves_execute_nothing("src/m0.rs")
}

#[test]
fn a_save_after_an_edit_of_the_crate_root_calculates_nothing() -> Result<()> {
    assert_the_saves_execute_nothing("src/lib.rs")
}
