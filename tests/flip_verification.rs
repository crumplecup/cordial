//! A flip writes the cfg of the local crates and nothing else, so what it makes salsa verify again is what reads a cfg. Every flip of an
//! incremental run of cordial verified about half a million memos, most of them the trees, id maps and macro arguments of files that
//! read no cfg: the text of a local file was written at the lowest durability, the same as the cfg, so a write of the cfg was a write
//! of the lowest durability that every memo of a local file was out of date for.

use cordial::{CfgPlanning, CrateTarget, SavedState, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};

const LIBRARY: &str = "\
pub fn ordinary() {}

#[cfg(kani)]
pub fn harness() { ordinary(); }

pub fn another() { ordinary(); }
";

#[test]
fn what_reads_no_cfg_is_not_verified_again_by_a_flip() -> Result<()> {
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(root.path().join("Cargo.toml"), "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
        .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved: SavedState = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut session = SourceDatabase::load_saved(root.path(), &options, Some(saved)).into_diagnostic()?;
    session.project(&CrateTarget::new("gated", root.path()), &[root.path().join("src/lib.rs")]).into_diagnostic()?;

    // The files were parsed once, in the ordinary build, before the flip that the context makes: a flip that verifies them is the cost.
    let verified = salsa::deep_verifications_by_ingredient();
    let of = |name: &str| verified.get(name).copied().unwrap_or_default();
    for query in ["EditionedFileId::parse_", "HirFileId::ast_id_map_"] {
        assert_eq!(
            of(query),
            (0, 0),
            "a flip walked the memos of {query}, which read the text of a file and no cfg: {:?}",
            verified.iter().filter(|(_, (memos, _))| *memos > 0).collect::<Vec<_>>()
        );
    }
    Ok(())
}
