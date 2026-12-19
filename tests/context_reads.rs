//! Native read capabilities end before edits; only owned evidence crosses them.

use std::error::Error;
use std::path::Path;

use cordial::{
    CordialResult, SemanticFunction, SemanticGapReason, SemanticReturnContract, SemanticType,
    SourceDatabase,
};
use miette::{IntoDiagnostic, Result};

const INITIAL: &str = "pub fn leaf() -> u32 { 7 }\npub fn caller() -> u32 { leaf() }\n";
const EDITED: &str =
    "pub fn leaf() -> u64 { 7 }\npub fn caller() -> u64 { let _ = || {}; leaf() }\n";

fn specimen() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='context_reads'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), INITIAL).into_diagnostic()?;
    Ok(root)
}

fn read(db: &SourceDatabase, path: &Path) -> CordialResult<Vec<SemanticFunction>> {
    db.read_context(|read| {
        let mut facts = Vec::new();
        for function in read.functions(path)? {
            if let Some(evidence) = function.evidence()? {
                assert_eq!(*evidence.definition(), function.definition());
                facts.push(evidence);
            }
        }
        Ok(facts)
    })
}

fn assert_output(facts: &SemanticFunction, name: &str) {
    assert_eq!(
        facts.output(),
        &SemanticReturnContract::Other(SemanticType::Scalar(name.to_owned()))
    );
    assert_eq!(facts.calls().len(), 1);
    assert_eq!(facts.calls()[0].output(), facts.output());
}

fn assert_call_range(facts: &SemanticFunction, source: &str) {
    let range = facts.calls()[0]
        .origin()
        .written_range()
        .expect("the direct call has a written source range");
    assert_eq!(&source[range.start()..range.end()], "leaf()");
}

#[test]
fn owned_evidence_survives_an_edit_and_the_next_read_uses_current_source() -> Result<()> {
    let root = specimen()?;
    let path = root.path().join("src/lib.rs");
    let mut db = SourceDatabase::load(root.path()).into_diagnostic()?;
    let before = read(&db, &path).into_diagnostic()?;
    assert_eq!(before.len(), 2);
    let caller = &before[1];
    assert_output(caller, "u32");
    assert_call_range(caller, INITIAL);
    assert!(caller.coverage().as_ref().expect("coverage").is_complete());

    db.change_file(&path, EDITED.to_owned()).into_diagnostic()?;
    let after = read(&db, &path).into_diagnostic()?;
    assert_eq!(after.len(), 2);
    assert_output(&after[1], "u64");
    assert_call_range(&after[1], EDITED);
    assert!(
        after[1]
            .coverage()
            .as_ref()
            .expect("coverage")
            .gaps()
            .iter()
            .any(|gap| gap.reason() == SemanticGapReason::Closure)
    );
    assert_output(caller, "u32");
    assert_call_range(caller, INITIAL);
    assert!(caller.coverage().as_ref().expect("coverage").is_complete());
    Ok(())
}

#[test]
fn cancellation_preserves_its_source_and_other_panics_propagate() -> Result<()> {
    let root = specimen()?;
    let path = root.path().join("src/lib.rs");
    let db = SourceDatabase::load(root.path()).into_diagnostic()?;
    let cancelled =
        db.read_context::<()>(|_| std::panic::resume_unwind(Box::new(salsa::Cancelled::Local)));
    let error = cancelled.expect_err("the native session returns cancellation");
    assert!(matches!(
        error
            .source()
            .and_then(|source| source.downcast_ref::<salsa::Cancelled>()),
        Some(salsa::Cancelled::Local)
    ));

    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        db.read_context::<()>(|_| std::panic::resume_unwind(Box::new("ordinary panic")))
    }))
    .expect_err("a non-cancellation panic must propagate");
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"ordinary panic"));
    assert_eq!(read(&db, &path).into_diagnostic()?.len(), 2);
    Ok(())
}
