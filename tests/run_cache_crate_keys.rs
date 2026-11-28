//! The cached analysis of a crate is kept while the crates it can see are unchanged: an edit to a file of a crate that
//! it does not depend on leaves it as it was, and an edit to its own files or to those of a crate it depends on does not.

use cordial::testing::run_cache_digest_of_crate;
use std::path::Path;

/// Which file of the project is edited.
#[derive(Clone, Copy)]
enum Edit {
    /// A source of the crate the analysed one depends on.
    SomethingToCatch,
    /// A source of the analysed crate itself.
    OwnSource,
    /// A source of a crate that neither depends on the analysed one nor is depended on by it.
    NothingToSee,
}

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().expect("a directory")).expect("a directory");
    std::fs::write(path, text).expect("a file");
}

/// A workspace of `base`, `user` (which depends on `base`) and `lone` (which depends on nothing).
fn workspace() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("a directory");
    write(
        root.path(),
        "Cargo.toml",
        "[workspace]\nresolver = \"2\"\nmembers = [\"base\", \"user\", \"lone\"]\n",
    );
    let manifest = |name: &str, dependencies: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n{dependencies}"
        )
    };
    write(root.path(), "base/Cargo.toml", &manifest("base", ""));
    write(root.path(), "user/Cargo.toml", &manifest("user", "base = { path = \"../base\" }\n"));
    write(root.path(), "lone/Cargo.toml", &manifest("lone", ""));
    for name in ["base", "user", "lone"] {
        write(root.path(), &format!("{name}/src/lib.rs"), "pub fn a() {}\n");
    }
    root
}

/// Whether the digest of `user` is not the same after the edit.
fn digest_of_user_changes_after(edit: Edit) -> bool {
    let root = workspace();
    let before = run_cache_digest_of_crate(root.path(), "user").expect("a digest");
    let file = match edit {
        Edit::SomethingToCatch => "base/src/lib.rs",
        Edit::OwnSource => "user/src/lib.rs",
        Edit::NothingToSee => "lone/src/lib.rs",
    };
    write(root.path(), file, "pub fn b() {}\n");
    before != run_cache_digest_of_crate(root.path(), "user").expect("a digest")
}

#[test]
fn an_edit_changes_the_key_of_a_crate_only_when_the_crate_can_see_it() {
    assert!(digest_of_user_changes_after(Edit::SomethingToCatch), "an edit of a dependency");
    assert!(digest_of_user_changes_after(Edit::OwnSource), "an edit of its own source");
    assert!(
        !digest_of_user_changes_after(Edit::NothingToSee),
        "an edit of a crate it has nothing to do with changed its key"
    );
}
