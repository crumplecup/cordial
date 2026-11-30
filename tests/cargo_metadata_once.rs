//! What `cargo metadata` says of a project is asked of cargo once, without the registry, and again only when a manifest or the lock changed.
//!
//! A run of cordial asked it about twenty times, and each was 6.1 s for cordial's own graph (1.0 s with `--offline`). Cargo here is a shim that
//! writes down what it is asked and does the work, so that what is counted is what was run.

use std::path::{Path, PathBuf};

use cordial::{MetadataKind, workspace_metadata_using};

/// A `cargo` that logs its arguments and runs the real one, and fails when asked to be offline if `refuse_offline`.
fn shim(dir: &Path, refuse_offline: bool) -> (PathBuf, PathBuf) {
    let log = dir.join("calls.log");
    let real = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let refuse = if refuse_offline { "case \"$*\" in *--offline*) exit 1;; esac\n" } else { "" };
    let script = dir.join("cargo");
    std::fs::write(&script, format!("#!/bin/sh\necho \"$*\" >> {}\n{refuse}exec {real} \"$@\"\n", log.display())).expect("a shim");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("executable");
    (script, log)
}

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("a directory");
    std::fs::create_dir_all(root.path().join("src")).expect("src");
    std::fs::write(root.path().join("Cargo.toml"), "[package]\nname='kept'\nversion='0.1.0'\nedition='2024'\n[workspace]\n").expect("manifest");
    std::fs::write(root.path().join("src/lib.rs"), "pub fn f() {}\n").expect("source");
    root
}

fn calls(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_owned).collect()
}

#[test]
fn asked_again_and_again_it_is_one_call_to_cargo_and_that_one_is_offline() {
    let (tools, root) = (tempfile::tempdir().expect("a directory"), project());
    let (cargo, log) = shim(tools.path(), false);
    for _ in 0..5 {
        let metadata = workspace_metadata_using(Some(&cargo), root.path(), MetadataKind::Default).expect("metadata");
        assert_eq!(metadata.workspace_members.len(), 1);
    }
    let asked = calls(&log);
    assert_eq!(asked.len(), 1, "five questions, one call: {asked:?}");
    assert!(asked[0].contains("--offline"), "and it does not look at the registry: {asked:?}");
}

#[test]
fn a_kind_of_answer_is_not_another() {
    let (tools, root) = (tempfile::tempdir().expect("a directory"), project());
    let (cargo, log) = shim(tools.path(), false);
    for kind in [MetadataKind::Default, MetadataKind::NoDependencies, MetadataKind::Default, MetadataKind::NoDependencies, MetadataKind::AllFeatures] {
        workspace_metadata_using(Some(&cargo), root.path(), kind).expect("metadata");
    }
    assert_eq!(calls(&log).len(), 3, "one for each kind: {:?}", calls(&log));
}

#[test]
fn a_manifest_that_changed_is_asked_again() {
    let (tools, root) = (tempfile::tempdir().expect("a directory"), project());
    let (cargo, log) = shim(tools.path(), false);
    workspace_metadata_using(Some(&cargo), root.path(), MetadataKind::Default).expect("metadata");
    // A version bump, which is what changes what is said of the package.
    let manifest = root.path().join("Cargo.toml");
    std::fs::write(&manifest, "[package]\nname='kept'\nversion='0.2.0'\nedition='2024'\n[workspace]\n").expect("manifest");
    std::fs::File::options().write(true).open(&manifest).expect("open").set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).expect("a later time");
    let again = workspace_metadata_using(Some(&cargo), root.path(), MetadataKind::Default).expect("metadata");
    assert_eq!(calls(&log).len(), 2, "asked again: {:?}", calls(&log));
    assert_eq!(again.workspace_packages()[0].version.to_string(), "0.2.0", "and the answer is the new one");
}

#[test]
fn what_cargo_cannot_say_offline_is_asked_as_it_was_and_kept() {
    let (tools, root) = (tempfile::tempdir().expect("a directory"), project());
    let (cargo, log) = shim(tools.path(), true);
    for _ in 0..3 {
        workspace_metadata_using(Some(&cargo), root.path(), MetadataKind::Default).expect("metadata, as it was asked before");
    }
    let asked = calls(&log);
    assert_eq!(asked.len(), 2, "offline refused, then asked as it was, then kept: {asked:?}");
    assert!(asked[0].contains("--offline") && !asked[1].contains("--offline"), "{asked:?}");
}
