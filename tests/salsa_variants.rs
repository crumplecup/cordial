//! A result computed under a flip is kept, and given back, by what it read, in a later flip and in a later process.
//!
//! A flip's results are neither the ordinary state's nor out of date: the next flip of the same context reads the same values and wants the same results. They are told apart by
//! what they read, compared by value: a result is given back when everything it read has the value it had, and computed when anything does not.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use salsa::{Database, Setter, Storage};

static RUNS: AtomicUsize = AtomicUsize::new(0);

/// The tests count the runs of one query, so they run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[salsa::input(persist, singleton)]
struct Setting {
    #[returns(copy)]
    value: usize,
}

/// What reads the setting through a query that is saved too, as results read other results.
#[salsa::tracked(returns(copy), persist)]
fn read(db: &dyn Database) -> usize {
    Setting::get(db).value(db)
}

/// What is not saved is read through, as a parse is: what a result read of it is what it read.
#[salsa::tracked(returns(copy))]
fn unsaved(db: &dyn Database) -> usize {
    read(db)
}

#[salsa::tracked(returns(copy), persist)]
fn derived(db: &dyn Database) -> usize {
    RUNS.fetch_add(1, Ordering::Relaxed);
    unsaved(db) * 10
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
}

fn save(db: &mut Db) -> Saved {
    <dyn Database>::verify_persisted_memos_by_closure_part(db, 0, 1);
    <dyn Database>::verify_persisted_memos_without_running_part(db, 0, 1);
    let mut header = Vec::new();
    let mut segments = Vec::new();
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
            Ok(())
        },
    )
    .expect("a save to memory");
    Saved { header, segments }
}

fn restore(saved: &Saved) -> Db {
    let mut db = Db::default();
    let header: salsa::SegmentHeader = rmp_serde::from_slice(&saved.header).expect("a header");
    for (index, bytes) in &saved.segments {
        <dyn Database>::restore_segment(&mut db, &header, *index, &mut rmp_serde::Deserializer::new(bytes.as_slice())).expect("a segment restores");
    }
    <dyn Database>::finish_segments(&mut db, header);
    <dyn Database>::init_view_casters(&db);
    db
}

/// A flip to `flipped` that is written back, as a pass over a context does it.
fn flip(db: &mut Db, flipped: usize) {
    let setting = Setting::get(db);
    let ordinary = setting.value(db);
    <dyn Database>::record_memo_layer(db);
    setting.set_value(db).to(flipped);
    assert_eq!(derived(db), flipped * 10);
    <dyn Database>::keep_variants(db);
    setting.set_value(db).to(ordinary);
    let _layer = <dyn Database>::end_memo_layer(db);
}

/// A database whose ordinary setting is 1 and in which a flip to 2 was made and written back.
fn flipped_once() -> Db {
    let mut db = Db::default();
    Setting::new(&db, 1);
    assert_eq!(derived(&db), 10);
    flip(&mut db, 2);
    assert_eq!(derived(&db), 10, "not vacuous: the ordinary result is the one in force after the flip");
    db
}

/// What `derived` says in a restored process under `setting`, and how many times it ran to say it.
fn asked_after_a_restore(setting: usize) -> (usize, usize) {
    let saved = save(&mut flipped_once());
    let mut db = restore(&saved);
    Setting::get(&db).set_value(&mut db).to(setting);
    let before = RUNS.load(Ordering::Relaxed);
    let said = derived(&db);
    (said, RUNS.load(Ordering::Relaxed) - before)
}

#[test]
fn a_result_of_a_flip_is_given_back_to_a_later_process_whose_values_are_those_it_read() {
    let _serial = serial();
    assert_eq!(asked_after_a_restore(2), (20, 0), "(the answer, the runs it took)");
}

#[test]
fn a_result_is_computed_when_a_value_it_read_is_not_what_it_was() {
    let _serial = serial();
    assert_eq!(asked_after_a_restore(3), (30, 1), "(the answer, the runs it took)");
}

#[test]
fn a_result_of_a_flip_is_given_back_to_the_next_flip_of_the_same_values() {
    let _serial = serial();
    let mut db = flipped_once();
    let before = RUNS.load(Ordering::Relaxed);
    flip(&mut db, 2);
    assert_eq!(RUNS.load(Ordering::Relaxed) - before, 0, "the second flip to the same setting ran the query again");
}

#[test]
fn a_result_that_was_given_back_is_computed_again_when_what_it_read_is_written() {
    let _serial = serial();
    let mut db = flipped_once();
    let setting = Setting::get(&db);
    setting.set_value(&mut db).to(2);
    let before = RUNS.load(Ordering::Relaxed);
    assert_eq!(derived(&db), 20);
    assert_eq!(RUNS.load(Ordering::Relaxed) - before, 0, "not vacuous: the kept result is the one given");
    setting.set_value(&mut db).to(3);
    assert_eq!((derived(&db), RUNS.load(Ordering::Relaxed) - before), (30, 1));
}
