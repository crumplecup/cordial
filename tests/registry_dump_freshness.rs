//! A cached registry dump is reused only while it is newer than the
//! workspace sources and was built with the current feature set.

use std::time::{Duration, SystemTime};

use miette::IntoDiagnostic;

use cordial::testing::{AMENABLE_DUMP_REGISTRY_FEATURES, registry_dump_is_fresh, source_digest};

fn set_mtime(path: &std::path::Path, time: SystemTime) -> miette::Result<()> {
    std::fs::File::options()
        .write(true)
        .open(path)
        .into_diagnostic()?
        .set_modified(time)
        .into_diagnostic()
}

#[test]
fn dump_is_fresh_only_when_newer_than_sources_and_features_match() -> miette::Result<()> {
    cordial::init_tracing();
    let dir = tempfile::tempdir().into_diagnostic()?;
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).into_diagnostic()?;
    let source = workspace.join("src/lib.rs");
    std::fs::write(&source, "").into_diagnostic()?;
    let dump = dir.path().join("amenable-registry.dump.json");
    std::fs::write(&dump, "{}").into_diagnostic()?;
    let now = SystemTime::now();
    set_mtime(&source, now - Duration::from_secs(100))?;
    set_mtime(&dump, now)?;

    assert!(
        !registry_dump_is_fresh(&workspace, &dump),
        "no features sidecar"
    );

    std::fs::write(
        dump.with_extension("features"),
        AMENABLE_DUMP_REGISTRY_FEATURES,
    )
    .into_diagnostic()?;
    assert!(registry_dump_is_fresh(&workspace, &dump));

    set_mtime(&source, now + Duration::from_secs(100))?;
    assert!(!registry_dump_is_fresh(&workspace, &dump), "source newer");

    set_mtime(&source, now - Duration::from_secs(100))?;
    std::fs::write(dump.with_extension("features"), "creusot").into_diagnostic()?;
    assert!(
        !registry_dump_is_fresh(&workspace, &dump),
        "features differ"
    );
    Ok(())
}

/// An edit to the source a dump was built from, after which the source is newer than the dump.
#[derive(Clone, Copy, Debug)]
enum Edit {
    /// A token changed: a build registers something else.
    SomethingToCatch,
    /// Documentation changed: a macro can read it.
    DocumentationToCatch,
    /// A plain comment and the layout changed: nothing a build registers.
    NothingToSee,
}

impl Edit {
    const BUILT_FROM: &'static str = "/// Adds.\nfn add(a: u8) -> u8 { a }\n";

    fn edited(self) -> &'static str {
        match self {
            Self::SomethingToCatch => "/// Adds.\nfn add(a: u8) -> u8 { a + 1 }\n",
            Self::DocumentationToCatch => "/// Adds one.\nfn add(a: u8) -> u8 { a }\n",
            Self::NothingToSee => {
                "// a plain comment\n/// Adds.\nfn   add(a: u8)\n    -> u8 { a } // trailing\n"
            }
        }
    }

    fn leaves_the_dump_fresh(self) -> bool {
        matches!(self, Self::NothingToSee)
    }
}

/// Whether a dump built from [`Edit::BUILT_FROM`] is fresh once the source is `edit`ed, so that it is newer than the dump.
fn fresh_after(edit: Edit) -> miette::Result<bool> {
    cordial::init_tracing();
    let dir = tempfile::tempdir().into_diagnostic()?;
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).into_diagnostic()?;
    let source = workspace.join("src/lib.rs");
    std::fs::write(&source, Edit::BUILT_FROM).into_diagnostic()?;
    let dump = dir.path().join("amenable-registry.dump.json");
    std::fs::write(&dump, "{}").into_diagnostic()?;
    std::fs::write(
        dump.with_extension("features"),
        AMENABLE_DUMP_REGISTRY_FEATURES,
    )
    .into_diagnostic()?;
    let digest = source_digest(&workspace).ok_or_else(|| miette::miette!("no digest of the sources"))?;
    std::fs::write(dump.with_extension("sources"), digest.to_string()).into_diagnostic()?;
    let now = SystemTime::now();
    set_mtime(&source, now - Duration::from_secs(100))?;
    set_mtime(&dump, now)?;
    assert!(
        registry_dump_is_fresh(&workspace, &dump),
        "the sources the dump was built from are not newer than it"
    );

    std::fs::write(&source, edit.edited()).into_diagnostic()?;
    set_mtime(&source, now + Duration::from_secs(100))?;
    Ok(registry_dump_is_fresh(&workspace, &dump))
}

#[test]
fn dump_older_than_a_source_is_fresh_only_when_the_edit_changed_no_token() -> miette::Result<()> {
    for edit in [
        Edit::SomethingToCatch,
        Edit::DocumentationToCatch,
        Edit::NothingToSee,
    ] {
        assert_eq!(
            fresh_after(edit)?,
            edit.leaves_the_dump_fresh(),
            "after {edit:?}"
        );
    }
    Ok(())
}
