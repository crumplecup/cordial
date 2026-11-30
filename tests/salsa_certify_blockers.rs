//! A pass that leaves a memo says why, at the memo that cannot be shown valid and not at everything above it.
//!
//! An incremental run of cordial on itself left 2.6 M memos after each flip, and named a reason for 1.5 M of them: the rest were left by
//! a memo that could not be shown valid by what it read, and said nothing of why. A memo that read something untracked is the root of
//! such a chain, and the memos that read it are left for it, not for the same reason: the first is what to fix.

use salsa::{Database, Durability, Setter, Storage};

#[salsa::input]
struct Cell {
    #[returns(copy)]
    value: usize,
}

#[salsa::tracked(returns(copy))]
fn reads_untracked(db: &dyn Database, cell: Cell) -> usize {
    db.report_untracked_read();
    cell.value(db)
}

#[salsa::tracked(returns(copy))]
fn reads_that(db: &dyn Database, cell: Cell) -> usize {
    reads_untracked(db, cell) + 1
}

#[salsa::tracked(returns(copy))]
fn reads_only_the_cell(db: &dyn Database, cell: Cell) -> usize {
    cell.value(db) + 1
}

#[salsa::db]
#[derive(Clone, Default)]
struct Db {
    storage: Storage<Self>,
}

#[salsa::db]
impl Database for Db {}

#[test]
fn the_memo_that_read_something_untracked_is_named_and_what_read_it_is_left_for_it() {
    let mut db = Db::default();
    let cell = Cell::builder(1).durability(Durability::LOW).new(&db);
    let other = Cell::builder(1).durability(Durability::LOW).new(&db);
    assert_eq!(reads_that(&db, cell), 2);
    assert_eq!(reads_only_the_cell(&db, other), 2);
    // A write nothing read: every memo is out of date by durability, and none by what it read.
    Cell::builder(0).durability(Durability::LOW).new(&db).set_value(&mut db).to(9);
    let report = salsa::Database::certify_unchanged_memos(&mut db);
    let said = |what: &str| report.left_for.iter().find(|(name, _)| name.contains(what)).map(|(_, count)| *count);
    assert_eq!(said("reads_untracked: itself read something untracked"), Some(1), "the root names itself: {report:?}");
    assert_eq!(said("reads_that: reads_untracked not shown"), Some(1), "what read it names it: {report:?}");
    assert!(report.certified >= 1, "what read neither is shown valid: {report:?}");
    assert_eq!(report.left, 2, "and nothing else is left: {report:?}");
}
