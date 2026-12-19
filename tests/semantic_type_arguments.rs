//! Borrowed native type arguments become bounded, distinct shared facts.

use std::collections::BTreeMap;
use std::path::Path;

use cordial::{
    SemanticFunction, SemanticGapReason, SemanticReturnContract, SemanticType, SourceDatabase,
};
use miette::{IntoDiagnostic, Result};

const SOURCE: &str = "\
pub struct Failure<T>(T);
pub struct Envelope<T>(T);
pub struct Fault;
pub struct SizedFailure<const N: usize>;
pub struct BorrowedFailure<'a>(&'a str);
pub struct Fan<A, B, C, D>(A, B, C, D);
pub type Alias = Result<Envelope<u32>, Failure<Envelope<Fault>>>;
pub fn narrow() -> Result<(), Failure<u32>> { loop {} }
pub fn wide() -> Result<(), Failure<u64>> { loop {} }
pub fn nested() -> Alias { loop {} }
pub fn root() { let _ = narrow(); let _ = wide(); }
pub fn referenced() -> Envelope<&'static str> { loop {} }
pub fn const_arg() -> SizedFailure<4> { loop {} }
pub fn lifetime_arg() -> BorrowedFailure<'static> { loop {} }
pub fn referenced_result() -> &'static Result<u32, u64> { loop {} }
";

fn specimen(source: &str) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='type_arguments'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), source).into_diagnostic()?;
    Ok(root)
}

fn read(db: &SourceDatabase, path: &Path) -> Result<BTreeMap<String, SemanticFunction>> {
    db.read_context(|read| {
        let mut facts = BTreeMap::new();
        for function in read.functions(path)? {
            if let Some(fact) = function.evidence()? {
                facts.insert(fact.label().to_owned(), fact);
            }
        }
        Ok(facts)
    })
    .into_diagnostic()
}

fn adt<'a>(ty: &'a SemanticType, expected: &str) -> &'a [SemanticType] {
    let SemanticType::Adt {
        label, arguments, ..
    } = ty
    else {
        panic!("expected {expected}, got {ty:?}");
    };
    assert_eq!(label, expected);
    arguments
}

fn error(facts: &SemanticFunction) -> &SemanticType {
    let SemanticReturnContract::Result { error, .. } = facts.output() else {
        panic!("expected core Result: {:?}", facts.output());
    };
    error
}

#[test]
fn generic_contracts_preserve_arguments_across_calls_aliases_and_edits() -> Result<()> {
    let root = specimen(SOURCE)?;
    let path = root.path().join("src/lib.rs");
    let mut db = SourceDatabase::load(root.path()).into_diagnostic()?;
    let before = read(&db, &path)?;
    let narrow = error(&before["narrow"]);
    let wide = error(&before["wide"]);
    assert_eq!(adt(narrow, "Failure"), [SemanticType::Scalar("u32".into())]);
    assert_eq!(adt(wide, "Failure"), [SemanticType::Scalar("u64".into())]);
    assert_ne!(narrow, wide);
    let reachable = before["root"].reachable_result_errors();
    assert_eq!(reachable.len(), 2, "instantiations must not be conflated");
    assert!(reachable.contains(narrow));
    assert!(reachable.contains(wide));
    for call in before["root"].calls() {
        let SemanticReturnContract::Result { error, .. } = call.output() else {
            panic!("resolved call output: {call:?}");
        };
        assert!(reachable.contains(error));
    }
    let nested = error(&before["nested"]);
    assert!(adt(&adt(&adt(nested, "Failure")[0], "Envelope")[0], "Fault").is_empty());
    for label in ["narrow", "wide", "nested", "root"] {
        assert!(
            before[label]
                .coverage()
                .as_ref()
                .expect("coverage")
                .is_complete(),
            "{label}"
        );
    }
    let SemanticReturnContract::Other(reference) = before["referenced"].output() else {
        panic!("a reference argument must not be erased");
    };
    assert_eq!(adt(reference, "Envelope"), [SemanticType::Unsupported]);
    for label in ["const_arg", "lifetime_arg", "referenced_result"] {
        assert_eq!(
            before[label].output(),
            &SemanticReturnContract::Other(SemanticType::Unsupported)
        );
    }
    for label in [
        "referenced",
        "const_arg",
        "lifetime_arg",
        "referenced_result",
    ] {
        assert!(*before[label].incomplete());
        assert!(
            before[label]
                .coverage()
                .as_ref()
                .expect("coverage")
                .gaps()
                .iter()
                .any(|gap| gap.reason() == SemanticGapReason::UnsupportedOutput)
        );
    }

    db.change_file(&path, SOURCE.replace("Failure<u64>", "Failure<u16>"))
        .into_diagnostic()?;
    let after = read(&db, &path)?;
    let changed = error(&after["wide"]);
    assert_eq!(
        adt(changed, "Failure"),
        [SemanticType::Scalar("u16".into())]
    );
    assert!(after["root"].reachable_result_errors().contains(changed));
    assert!(!after["root"].reachable_result_errors().contains(wide));
    assert_eq!(adt(wide, "Failure"), [SemanticType::Scalar("u64".into())]);
    Ok(())
}

#[test]
fn excessive_depth_and_breadth_leave_explicit_coverage_gaps() -> Result<()> {
    let deep = (0..12).fold("u32".to_owned(), |inner, _| format!("Envelope<{inner}>"));
    let broad = (0..3).fold("u32".to_owned(), |inner, _| {
        format!("Fan<{inner}, {inner}, {inner}, {inner}>")
    });
    let source = format!(
        "{SOURCE}\npub fn deep() -> {deep} {{ loop {{}} }}\npub fn broad() -> {broad} {{ loop {{}} }}\n"
    );
    let root = specimen(&source)?;
    let db = SourceDatabase::load(root.path()).into_diagnostic()?;
    let facts = read(&db, &root.path().join("src/lib.rs"))?;
    for label in ["deep", "broad"] {
        assert_eq!(
            facts[label].output(),
            &SemanticReturnContract::Other(SemanticType::Unsupported)
        );
        assert!(*facts[label].incomplete());
        assert!(
            facts[label]
                .coverage()
                .as_ref()
                .expect("coverage")
                .gaps()
                .iter()
                .any(|gap| gap.reason() == SemanticGapReason::UnsupportedOutput)
        );
    }
    Ok(())
}
