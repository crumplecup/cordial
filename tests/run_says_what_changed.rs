//! A run says, as numbers in its record, what each change to how a state is saved, restored and read did.
//!
//! The changes of a long stretch of work (chunks saved compressed, the files of a state read ahead, a context read only in the files it can
//! change, a restore that says what its memos depend on) are worth what the next record of cordial on itself says of them. This holds the record
//! to carry the numbers: that each is there, and not zero where the change has to show, from a run that saves and a run that restores.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SemanticContextKey, SourceDatabase, StoreLayout};
use miette::{IntoDiagnostic, Result};

const FILES: usize = 8;

fn workspace() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: String| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='gated'\nversion='0.1.0'\nedition='2024'\n[workspace]\n".to_owned())?;
    let mut library = String::from("#[cfg(kani)]\npub fn harness() {}\n");
    for file in 0..FILES {
        library.push_str(&format!("pub mod m{file};\n"));
        write(&format!("src/m{file}.rs"), format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"))?;
    }
    write("src/lib.rs", library)?;
    Ok(root)
}

#[test]
fn the_record_of_a_run_that_saves_and_one_that_restores_says_what_the_changes_did() -> Result<()> {
    cordial::init_tracing();
    let root = workspace()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let mut paths = vec![root.path().join("src/lib.rs")];
    paths.extend((0..FILES).map(|file| root.path().join(format!("src/m{file}.rs"))));
    for _ in 0..2 {
        SourceDatabase::load_saved(root.path(), &options, Some(saved.clone()))
            .into_diagnostic()?
            .project(&CrateTarget::new("gated", root.path()), &paths)
            .into_diagnostic()?;
    }
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let values = metrics.values();
    let value = |name: &str| values.get(name).copied();
    let keys = |part: &str| values.keys().filter(|name| name.contains(part)).take(12).collect::<Vec<_>>();

    // Chunks saved compressed: what they were and what is stored of them, and the time compressing took.
    assert!(value("cache.chunks.chunk_bytes_stored").is_some_and(|bytes| bytes > 0), "the stored size of the chunks: {:?}", keys("chunk"));
    assert!(value("cache.chunks.micros_compressing").is_some(), "the time spent compressing: {:?}", keys("micros"));
    // The files of a state read ahead, and what each segment waited on files and what its memos were given to depend on.
    assert!(value("cache.prefetched_files").is_some_and(|files| files > 0), "the files read ahead: {:?}", keys("prefetch"));
    assert!(values.keys().any(|name| name.starts_with("cache.") && name.ends_with(".file_wait_micros") && name != "cache.file_wait_micros"), "each segment says what it waited on files: {:?}", keys("wait"));
    let per_segment_edges: u64 = values.iter().filter(|(name, _)| name.starts_with("cache.") && name.ends_with(".edges") && name.as_str() != "cache.edges").map(|(_, count)| *count).sum();
    assert!(per_segment_edges > 0, "each segment says how many edges its memos were given: {:?}", keys(".edges"));
    // A context read only in the files it can change: how many it did not read, and what it considered.
    assert!(value("semantic.contexts.skipped_files").is_some_and(|files| files >= 1), "the files not read: {:?}", keys("skipped"));
    assert!(value("semantic.relevance.considered_files").is_some_and(|files| files >= FILES as u64), "the files considered: {:?}", keys("relevance"));
    // Where the time of loading the workspace went, by step.
    assert!(value("load.crate_graph.ms").is_some() && value("load.folders.ms").is_some(), "the steps of the load: {:?}", keys("load."));
    // The one pass that is left, after the restore, says what it did, and none says it of a flip.
    assert!(value("semantic.contexts.restore.certified_memos").is_some_and(|memos| memos > 0), "the restore pass: {:?}", keys("restore"));
    assert!(value("semantic.contexts.restore.certify_valid_by_durability").is_some(), "what the pass left to durability: {:?}", keys("durability"));
    assert!(value("semantic.contexts.flip.certified_memos").is_none(), "no pass at a flip: {:?}", keys("flip"));
    Ok(())
}
