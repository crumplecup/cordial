//! Finding which crate has a file asks the crates whose root file is above it first, and a file is not probed in every crate of its package.
//!
//! cordial's package has a library, a binary, eighteen examples and 346 integration tests in one source root. The first crate that has a
//! file was found by asking the crates of the root in turn, and a file of `src` was asked of the examples and tests that come before the
//! library: 51,815 (crate, file) pairs for 2,772 files, each a memo that a flip of any crate's cfg runs again (251,553 executions in an
//! incremental run). A crate whose root file is above the file is asked first.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SourceDatabase, StoreLayout};
use miette::{IntoDiagnostic, Result};


fn workspace(examples: usize, files: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: String| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n".to_owned())?;
    let mut library = String::new();
    for file in 0..files {
        library.push_str(&format!("pub mod m{file};\n"));
        write(&format!("src/m{file}.rs"), format!("pub fn f{file}() {{}}\npub fn g{file}() {{ f{file}(); }}\n"))?;
    }
    write("src/lib.rs", library)?;
    // A file that no crate has: nothing declares it a module. It can only be found out by asking every crate of the root, unless a table says.
    write("src/stray.rs", "pub fn nobody_has_this() {}\n".to_owned())?;
    for example in 0..examples {
        write(&format!("examples/e{example}.rs"), "fn main() {}\n".to_owned())?;
    }
    Ok(root)
}

/// How many (crate, file) pairs were asked, for a project of this many examples.
fn pairs(examples: usize, files: usize) -> Result<u64> {
    let root = workspace(examples, files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let before = cordial::read_run_metrics(&store);
    let mut paths = vec![root.path().join("src/lib.rs"), root.path().join("src/stray.rs")];
    paths.extend((0..files).map(|file| root.path().join(format!("src/m{file}.rs"))));
    SourceDatabase::load_saved(root.path(), &options, Some(saved))
        .into_diagnostic()?
        .project(&CrateTarget::new("host", root.path()), &paths)
        .into_diagnostic()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let after = cordial::read_run_metrics(&store);
    let counted = |name: &str| after.values().get(name).copied().unwrap_or(0).saturating_sub(before.values().get(name).copied().unwrap_or(0));
    Ok(counted("persistence.crate_modules_in_file.memos"))
}

#[test]
fn what_a_crate_adds_to_the_pairs_asked_does_not_depend_on_how_many_files_there_are() -> Result<()> {
    cordial::init_tracing();
    let (few, many) = (1, 14);
    // Each call counts what its own run asked: the record is read before and after it. What a crate adds is what its own files ask (its root
    // file in the ordinary build), and not each of the files of the package asked of it: with more files the crates are asked about no more.
    let mut added = Vec::new();
    for files in [2, 10] {
        let (at_few, at_many) = (pairs(few, files)?, pairs(many, files)?);
        tracing::info!(target: "cordial::specimen", files, at_few, at_many, "the (crate, file) pairs asked, with few examples and with many");
        assert!(at_few > 0, "not vacuous: {at_few} pairs were asked");
        added.push(at_many.saturating_sub(at_few));
    }
    // A crate asks about its own files, a few, and not about each file that no crate has: with 14 crates the stray file alone was 14 asks.
    assert!(
        added[0] <= 3 * (many - few) as u64,
        "{} more crates added {} pairs among 2 files: more than a few each",
        many - few,
        added[0]
    );
    assert!(
        added[1] <= added[0] + 2,
        "{} more crates added {} pairs among 2 files and {} among 10: each file is asked of the added crates too",
        many - few,
        added[0],
        added[1]
    );
    Ok(())
}
