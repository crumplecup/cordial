//! Every write of a local file's text is seen by what read it.
//!
//! The fork assigns workspace text LOW durability and library text HIGH durability. Both the
//! file-change path and direct text setters must invalidate queries that have read the text.

use ra_ap_ide_db::base_db::{FileChange, SourceDatabase, SourceRoot};
use ra_ap_ide_db::{ChangeWithProcMacros, RootDatabase, line_index};
use ra_ap_vfs::file_set::FileSet;
use ra_ap_vfs::{FileId, VfsPath};

const BEFORE: &str = "fn one() {}\n";
const AFTER: &str = "fn one() {}\nfn two() {}\n";

/// A database with one file in a root of the project's own, and a query that has read its text.
fn database() -> (RootDatabase, FileId, u32) {
    let mut db = RootDatabase::default();
    let file = FileId::from_raw(0);
    let mut files = FileSet::default();
    files.insert(file, VfsPath::new_virtual_path("/lib.rs".to_owned()));
    let mut change = FileChange::default();
    change.set_roots(vec![SourceRoot::new_local(files)]);
    change.change_file(file, Some(BEFORE.to_owned()));
    db.apply_change(ChangeWithProcMacros {
        source_change: change,
        proc_macros: None,
    });
    let length = length(&db, file);
    (db, file, length)
}

/// How long the text is, as a query that reads only the text says.
fn length(db: &RootDatabase, file: FileId) -> u32 {
    u32::from(line_index(db, file).len())
}

/// Whether what read the text is made again after `write`.
fn seen(write: impl FnOnce(&mut RootDatabase, FileId)) -> bool {
    let (mut db, file, before) = database();
    write(&mut db, file);
    length(&db, file) != before
}

#[test]
fn a_text_changed_by_a_change_is_seen() {
    assert!(seen(|db, file| {
        let mut change = FileChange::default();
        change.change_file(file, Some(AFTER.to_owned()));
        db.apply_change(ChangeWithProcMacros {
            source_change: change,
            proc_macros: None,
        });
    }));
}

#[test]
fn a_text_set_without_a_durability_is_seen() {
    assert!(
        seen(|db, file| db.set_file_text(file, AFTER)),
        "what read a local text did not see a write of it at the default durability"
    );
}

#[test]
fn a_text_set_as_an_allocation_without_a_durability_is_seen() {
    assert!(
        seen(|db, file| db.set_file_text_arc(file, triomphe::Arc::from(AFTER))),
        "what read a local text did not see a write of it at the default durability"
    );
}

#[test]
fn a_text_set_at_the_durability_of_its_file_is_seen() {
    assert!(seen(|db, file| {
        let durability = if db
            .source_root(db.file_source_root(file).source_root_id(db))
            .source_root(db)
            .is_library
        {
            salsa::Durability::HIGH
        } else {
            salsa::Durability::LOW
        };
        db.set_file_text_with_durability(file, AFTER, durability);
    }));
}
