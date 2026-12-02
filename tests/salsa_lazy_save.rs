//! A save that verifies by revisions and runs nothing keeps what a restore needs to find a stale memo stale.
//!
//! A memo that nothing asked about after its input was written is saved as it is held. The state after it must not call it current: whatever way the stamps are written, the memo
//! has to be compared with when the input was really written. This is what a change of the saved format is held to.

use std::sync::atomic::{AtomicUsize, Ordering};

use salsa::{Database, Setter, Storage};

static RUNS: AtomicUsize = AtomicUsize::new(0);

#[salsa::input(persist, singleton)]
struct Edited {
    #[returns(copy)]
    value: usize,
}

#[salsa::input(persist, singleton)]
struct Untouched {
    #[returns(copy)]
    value: usize,
}

#[salsa::tracked(returns(copy), persist)]
fn of_the_edited(db: &dyn Database) -> usize {
    RUNS.fetch_add(1, Ordering::Relaxed);
    Edited::get(db).value(db) * 10
}

#[salsa::tracked(returns(copy), persist)]
fn of_the_untouched(db: &dyn Database) -> usize {
    RUNS.fetch_add(1, Ordering::Relaxed);
    Untouched::get(db).value(db) * 10
}

#[salsa::db]
#[derive(Clone, Default)]
struct Db {
    storage: Storage<Self>,
}

#[salsa::db]
impl Database for Db {}

struct Saved {
    header: Vec<u8>,
    segments: Vec<(u32, Vec<u8>)>,
    /// The ingredients the save said hold what the state they were restored from holds: a caller keeps their bytes and does not take these.
    unchanged: Vec<&'static str>,
}

/// Save as cordial does: what can be shown current by revisions is marked so, and nothing is run for the rest.
fn save(db: &mut Db) -> Saved {
    <dyn Database>::verify_persisted_memos_by_closure_part(db, 0, 1);
    <dyn Database>::verify_persisted_memos_without_running_part(db, 0, 1);
    let mut header = Vec::new();
    let mut segments = Vec::new();
    let mut unchanged = Vec::new();
    <dyn Database>::save_segments::<rmp_serde::encode::Error>(
        db,
        |part| {
            rmp_serde::encode::write(&mut header, part)?;
            Ok(())
        },
        |segment, part| {
            let mut bytes = Vec::new();
            rmp_serde::encode::write(&mut bytes, part)?;
            segments.push((segment.index, bytes));
            if segment.unchanged {
                unchanged.push(segment.name);
            }
            Ok(())
        },
    )
    .expect("a save to memory");
    Saved { header, segments, unchanged }
}

fn restore(saved: &Saved) -> Db {
    let mut db = Db::default();
    let header: salsa::SegmentHeader = rmp_serde::from_slice(&saved.header).expect("a header");
    for (index, bytes) in &saved.segments {
        <dyn Database>::restore_segment(&mut db, &header, *index, &mut rmp_serde::Deserializer::new(bytes.as_slice())).expect("a segment restores");
    }
    <dyn Database>::finish_segments(&mut db, header);
    // A restored memo is verified before anything has called its function, which has to be set up first.
    <dyn Database>::init_view_casters(&db);
    db
}

#[test]
fn a_memo_saved_unasked_after_its_input_was_written_is_stale_to_every_process_after_and_the_others_run_nothing() {
    let mut db = Db::default();
    Edited::new(&db, 1);
    Untouched::new(&db, 1);
    assert_eq!((of_the_edited(&db), of_the_untouched(&db)), (10, 10));
    let first = save(&mut db);

    // The process after writes one input and asks nothing before it saves.
    let mut second = restore(&first);
    Edited::get(&second).set_value(&mut second).to(2);
    let runs = RUNS.load(Ordering::Relaxed);
    let after_the_write = save(&mut second);
    assert_eq!(RUNS.load(Ordering::Relaxed), runs, "the save ran a query");
    // The bytes the first state has of the memo say it is current, which it is not: they are not to be kept.
    assert!(!after_the_write.unchanged.contains(&"of_the_edited"), "{:?}", after_the_write.unchanged);
    assert!(after_the_write.unchanged.contains(&"of_the_untouched"), "not vacuous: what nothing wrote is kept: {:?}", after_the_write.unchanged);

    // And the one after that asks nothing either, and saves what it holds.
    let mut third = restore(&after_the_write);
    let passed_on = save(&mut third);

    let fourth = restore(&passed_on);
    let runs = RUNS.load(Ordering::Relaxed);
    assert_eq!(of_the_untouched(&fourth), 10);
    assert_eq!(RUNS.load(Ordering::Relaxed), runs, "the memo of the input nothing wrote ran again");
    assert_eq!(of_the_edited(&fourth), 20, "the memo of the written input was called current");
    assert_eq!(RUNS.load(Ordering::Relaxed), runs + 1);
}
