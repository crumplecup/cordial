//! What a run lets go of under pressure is chosen by what it has needed again: the kinds it rebuilt after the last time it let go are
//! let go of last, and it stops once the pressure is relieved. An incremental run of cordial let go of 473,980 values of three kinds of
//! query and rebuilt about 492,000 of them: every one was needed again, and a fixed order of kinds gave no reason to let go of
//! another kind before them.

use std::collections::HashMap;

use cordial::EvictionDemand;

const KINDS: [&str; 4] = ["tree", "expansion", "ids", "spans"];

/// The executions of each kind the run has made so far: what the run's own counts say.
fn executed<'a>(counts: &'a HashMap<&'static str, u64>) -> impl Fn(&str) -> u64 + 'a {
    move |kind| counts.get(kind).copied().unwrap_or(0)
}

#[test]
fn a_kind_never_needed_again_is_let_go_of_before_one_that_was_always_needed() {
    let mut demand = EvictionDemand::default();
    let mut counts: HashMap<&'static str, u64> = HashMap::new();
    // The first time: every kind is let go of, 100 values each.
    for kind in KINDS {
        demand.let_go(kind, 100, executed(&counts)(kind));
    }
    // After it the run rebuilt 100 of each of the expansions and the ids, and nothing of the trees and the spans.
    counts.insert("expansion", 100);
    counts.insert("ids", 100);
    let order = demand.order(&KINDS, executed(&counts));
    assert_eq!(
        order,
        ["tree", "spans", "expansion", "ids"],
        "what was never needed again goes first, and what always was goes last, each in the order the kinds are listed"
    );
}

#[test]
fn a_kind_the_run_has_not_yet_let_go_of_is_taken_to_be_needed_until_it_is_seen_not_to_be() {
    let mut demand = EvictionDemand::default();
    let counts: HashMap<&'static str, u64> = HashMap::new();
    demand.let_go("tree", 100, 0);
    let order = demand.order(&KINDS, executed(&counts));
    assert_eq!(
        order,
        ["tree", "expansion", "ids", "spans"],
        "the tree was let go of and not needed again; the others are not known not to be needed"
    );
}

#[test]
fn how_much_was_needed_again_is_a_share_of_what_was_let_go_of_and_no_more_than_all_of_it() {
    let mut demand = EvictionDemand::default();
    demand.let_go("tree", 100, 0);
    // Executions include what ran for the first time as well as what was rebuilt: more than was let go of is all of it.
    assert_eq!(demand.needed_again("tree", 250), Some(100));
    assert_eq!(demand.needed_again("tree", 40), Some(40));
    assert_eq!(demand.needed_again("spans", 40), None, "nothing was let go of");
}

#[test]
fn what_was_rebuilt_since_the_last_time_adds_to_what_was_rebuilt_before() {
    let mut demand = EvictionDemand::default();
    demand.let_go("tree", 100, 0);
    // 50 rebuilt, then 100 more let go of: 50 of 200 so far, and the 40 after that make 90 of 200.
    demand.let_go("tree", 100, 50);
    assert_eq!(demand.needed_again("tree", 50), Some(25));
    assert_eq!(demand.needed_again("tree", 90), Some(45));
}

#[test]
fn values_are_let_go_of_in_order_only_until_the_pressure_is_relieved() {
    let order = ["tree", "spans", "expansion", "ids"];
    let dropped = std::cell::RefCell::new(Vec::<String>::new());
    let held = std::cell::Cell::new(3);
    let total = cordial::let_go_in_order(
        &order,
        |kind| {
            dropped.borrow_mut().push(kind.to_owned());
            held.set(held.get() - 1);
            10
        },
        || held.get() > 1,
    );
    assert_eq!(*dropped.borrow(), ["tree", "spans"], "the two that bring it under the line, and no more");
    assert_eq!(total, 20);
}

#[test]
fn what_the_last_run_needed_again_stands_for_a_kind_this_run_has_not_yet_let_go_of() {
    let mut demand = EvictionDemand::default();
    let counts: HashMap<&'static str, u64> = HashMap::new();
    demand.remember(HashMap::from([("expansion".to_owned(), 100), ("tree".to_owned(), 5)]));
    assert_eq!(demand.needed_again("tree", 0), Some(5), "the last run's figure");
    assert_eq!(demand.needed_again("spans", 0), None, "the last run knew nothing of it");
    assert_eq!(
        demand.order(&KINDS, executed(&counts)),
        ["tree", "expansion", "ids", "spans"],
        "the tree was little needed, and the expansions were all needed, like what is not known"
    );
    // This run lets go of the trees and needs 80% of them again: what it saw is what stands.
    demand.let_go("tree", 100, 0);
    assert_eq!(demand.needed_again("tree", 80), Some(80));
}

#[test]
fn the_need_a_run_saw_is_kept_for_the_next_and_a_missing_or_damaged_file_is_no_history() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("eviction_demand.json");
    assert!(EvictionDemand::read_history(&path).is_empty(), "no file, no history");
    std::fs::write(&path, "not json").expect("a file");
    assert!(EvictionDemand::read_history(&path).is_empty(), "a damaged file is no history");

    let mut demand = EvictionDemand::default();
    demand.let_go("tree", 100, 0);
    demand.let_go("ids", 50, 0);
    let counts: HashMap<&'static str, u64> = HashMap::from([("tree", 30), ("ids", 50)]);
    demand.write_history(&path, executed(&counts)).expect("the file is written");
    let read = EvictionDemand::read_history(&path);
    assert_eq!(read, HashMap::from([("tree".to_owned(), 30), ("ids".to_owned(), 100)]));
}
