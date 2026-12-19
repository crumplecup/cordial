//! A detached memo layer must keep its borrowed query outputs visible to GC.

use std::collections::BTreeSet;
use std::marker::PhantomData;

use salsa::{Database, Handle, Setter, Tracer};

// These are symbolic addresses. No allocation is freed or dereferenced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Token<'db>(usize, PhantomData<&'db ()>);

impl Handle for Token<'_> {
    fn address(&self) -> usize {
        self.0
    }
}

salsa::handle! {
    impl<'db> Token<'db>;
}

#[salsa::input]
struct Input {
    value: usize,
}

#[salsa::tracked]
fn borrowed<'db>(db: &'db dyn Database, input: Input) -> Token<'db> {
    Token(*input.value(db), PhantomData)
}

#[derive(Default, Debug)]
struct Roots(BTreeSet<usize>);

impl Tracer for Roots {
    fn mark(&mut self, address: usize) {
        self.0.insert(address);
    }
}

fn roots(db: &mut salsa::DatabaseImpl) -> BTreeSet<usize> {
    let mut roots = Roots::default();
    db.exclusive().trace_handles(&mut roots);
    roots.0
}

#[test]
fn resident_output_is_a_gc_root() {
    let mut db = salsa::DatabaseImpl::new();
    let input = Input::new(&db, 100);
    assert_eq!(borrowed(&db, input).0, 100);
    assert_eq!(roots(&mut db), BTreeSet::from([100]));
}

/// Expected to fail on the pinned fork: the flipped output disappears from
/// tracing while a detached layer still owns it and can restore it.
#[test]
#[ignore = "diagnostic for detached memo-layer GC roots"]
fn detached_layer_outputs_remain_gc_roots() {
    let mut db = salsa::DatabaseImpl::new();
    let input = Input::new(&db, 100);
    assert_eq!(borrowed(&db, input).0, 100);
    assert_eq!(roots(&mut db), BTreeSet::from([100]));

    db.record_memo_layer();
    input.set_value(&mut db).to(200);
    assert_eq!(borrowed(&db, input).0, 200);
    input.set_value(&mut db).to(100);
    let layer = db.end_memo_layer();
    assert!(!layer.is_empty(), "the flipped memo is still retained");
    assert!(
        db.exclusive().sole().is_some(),
        "a detached layer does not prevent the process-wide collection proof"
    );
    let detached_roots = roots(&mut db);

    input.set_value(&mut db).to(200);
    let ordinary = db.swap_memo_layer(layer);
    let restored_roots = roots(&mut db);
    assert!(restored_roots.contains(&200));
    assert_eq!(borrowed(&db, input).0, 200);
    drop(ordinary);

    assert!(
        detached_roots.contains(&200),
        "the restorable output must be traced while detached; detached={detached_roots:?}, restored={restored_roots:?}"
    );
}
