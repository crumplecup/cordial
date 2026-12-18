//! Restored whole maps must give the same module facts as a fresh analysis after edits.
//!
//! Per-module decode counters belonged to the former storage layout. Lazy decoding is checked
//! for whole-map creator memos in `ra_def_map_storage`; these exercise Cordial's saved-session path.

use std::path::Path;

use cordial::{
    CfgPlanning, CrateTarget, IrView, QueryBuilder, SavedState, SemanticCargoOptions,
    SourceDatabase,
};
use miette::{IntoDiagnostic, Result};

fn run(root: &Path, saved: &SavedState) -> Result<(bool, Vec<String>)> {
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let mut session =
        SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
    let restored = session.restored();
    let paths = ["lib.rs", "inner.rs", "spare.rs"].map(|file| root.join("src").join(file));
    let graph = session
        .project(&CrateTarget::new("restored_modules", root), &paths)
        .into_diagnostic()?;
    let query = QueryBuilder::new()
        .has_attr(cordial::ATTR_SEMANTIC_FUNCTION)
        .build();
    let mut facts = Vec::new();
    for node in graph.nodes_matching(&query) {
        let Some(function) = graph.semantic_function(node.id()).into_diagnostic()? else {
            continue;
        };
        let mut calls: Vec<_> = function
            .calls()
            .iter()
            .map(|call| format!("{:?}", call.callee()))
            .collect();
        calls.sort();
        facts.push(format!("{}: {calls:?}", function.label()));
    }
    facts.sort();
    Ok((restored, facts))
}

const LIB: &str = "pub mod inner; pub mod spare; pub fn caller() -> u8 { inner::b() }\n";
const INNER: &str = "pub fn b() -> u8 { 1 }\n";

fn restored_matches_fresh(
    lib: &str,
    inner: &str,
    added: Option<&str>,
    removed: Option<&str>,
) -> Result<()> {
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='restored_modules'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    for (file, text) in [
        ("lib.rs", LIB),
        ("inner.rs", INNER),
        ("spare.rs", "pub fn untouched() {}\n"),
    ] {
        std::fs::write(root.path().join("src").join(file), text).into_diagnostic()?;
    }
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("saved")).into_diagnostic()?;
    let (restored, before) = run(root.path(), &saved)?;
    assert!(
        restored,
        "the first project analysis starts from the sysroot base"
    );
    assert!(
        saved.directory().join("key").is_file(),
        "the project state was saved"
    );
    assert!(
        before.iter().any(|fact| fact.starts_with("b:")),
        "the original module was analysed"
    );
    std::fs::write(root.path().join("src/lib.rs"), lib).into_diagnostic()?;
    std::fs::write(root.path().join("src/inner.rs"), inner).into_diagnostic()?;
    let (restored, after) = run(root.path(), &saved)?;
    assert!(restored, "exercise a restored session, not a cold fallback");
    let fresh_state =
        cordial::testing::state_with_base(&state.path().join("fresh")).into_diagnostic()?;
    let (restored, fresh) = run(root.path(), &fresh_state)?;
    assert!(
        restored,
        "the independent analysis also starts from the sysroot base"
    );
    assert_eq!(after, fresh);
    assert!(after.iter().any(|fact| fact.starts_with("untouched:")));
    if let Some(name) = added {
        assert!(
            after
                .iter()
                .any(|fact| fact.starts_with(&format!("{name}:"))),
            "{after:?}"
        );
    }
    if let Some(name) = removed {
        assert!(
            !after
                .iter()
                .any(|fact| fact.starts_with(&format!("{name}:"))),
            "{after:?}"
        );
    }
    if added.is_none() && removed.is_none() {
        assert_eq!(after, before);
    }
    Ok(())
}

#[test]
fn a_comment_edit_preserves_restored_module_facts() -> Result<()> {
    restored_matches_fresh(LIB, "pub fn b() -> u8 { 1 }\n// comment\n", None, None)
}

#[test]
fn a_declaration_edit_replaces_restored_module_facts() -> Result<()> {
    restored_matches_fresh(
        "pub mod inner; pub mod spare; pub fn caller() -> u8 { inner::replacement() }\n",
        "pub fn replacement() -> u8 { 2 }\n",
        Some("replacement"),
        Some("b"),
    )
}

#[test]
fn an_undeclared_module_contributes_no_saved_function_facts() -> Result<()> {
    restored_matches_fresh(
        "pub mod spare; pub fn caller() -> u8 { 0 }\n",
        INNER,
        None,
        Some("b"),
    )
}
