//! The edition a file is parsed as, read without building any definition map.
//!
//! `Semantics::attach_first_edition` finds the file's module to learn its crate, which builds the
//! crate's definition map and every definition map under it, the sysroot's included. A file's
//! edition is its crate's, and the crate is one of the crates its source root holds: an input.
//! A run that only parses files (to scan them, or to read their saved facts) needs none of that.

use ra_ap_hir::EditionedFileId;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::relevant_crates;
use ra_ap_vfs::FileId;
use tracing::instrument;

/// A crate by its name and its number in both bases, for the events that mention one: a bare number
/// is something to look up elsewhere.
pub(super) fn crate_label(db: &RootDatabase, krate: ra_ap_ide_db::base_db::Crate) -> String {
    use salsa::plumbing::AsId;
    let bits = krate.as_id().as_bits();
    format!("{} (crate {bits} = {bits:#x})", crate_name(db, krate))
}

/// A crate's name, or what stands for it when it has none.
pub(super) fn crate_name(db: &RootDatabase, krate: ra_ap_ide_db::base_db::Crate) -> String {
    krate
        .extra_data(db).display_name
        .as_ref()
        .map_or_else(|| "(unnamed)".to_owned(), ToString::to_string)
}

/// `file` with the edition of the first crate that has it, or the current edition for a file no
/// crate has.
#[instrument(level = "trace", skip(db))]
#[hotpath::measure]
pub(super) fn edition_of(db: &RootDatabase, file: FileId) -> EditionedFileId {
    // The first crate that has the file, as a query of its own: what asks for the edition depends on that crate and not on the list of every
    // crate of the file's source root, which is longer by one for each test target that is added.
    let first = crate::loader::database::ra_queries::first_crate_of_file(db, file)
        // A file no crate has is the edition of the first crate of its source root, as it was.
        .or_else(|| relevant_crates(db, file).first().copied());
    if crate::loader::database::ra_queries::file_shares_root(db, file) {
        // A file of several crates (a cfg context names the files it does not change as the
        // original's): which crate is first decides the edition, so which it is is said.
        tracing::debug!(
            target: "cordial::semantic::crates",
            file = file.index(),
            first = %first.map_or_else(String::new, |krate| crate_label(db, krate)),
            "a file is in a source root of several crates: the first that has it gives its edition"
        );
    }
    match first {
        Some(krate) => EditionedFileId::new(db, file, krate.data(db).edition),
        None => EditionedFileId::current_edition(db, file),
    }
}
