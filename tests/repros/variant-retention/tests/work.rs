//! Bounded, opt-in measurement of work in native variant retention.
//!
//! Compare equal-sized graphs whose nodes create tracked outputs. The star shares
//! one leaf; the chain shares successively longer prefixes. Count serializer calls
//! only during retention, after every query has run. See the issue for interpretation;
//! completing this measurement does not establish an acceptable performance bound.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use salsa::{Database, Storage};
use serde::{Deserialize, Serialize};

static SERIALIZATIONS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, salsa::SalsaValue)]
struct Value(usize);

impl Serialize for Value {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        SERIALIZATIONS.fetch_add(1, Ordering::Relaxed);
        self.0.serialize(serializer)
    }
}

#[salsa::input(persist)]
struct Input {
    value: Value,
    previous: Option<Input>,
}

#[salsa::tracked(persist)]
struct Output<'db> {
    #[tracked]
    value: usize,
}

#[salsa::accumulator]
#[derive(Debug)]
struct Diagnostic;

#[salsa::tracked(returns(copy))]
fn native(db: &dyn Database, input: Input) -> usize {
    let previous = input
        .previous(db)
        .map_or(0, |previous| native(db, previous));
    *Output::new(db, previous + input.value(db).0).value(db)
}

#[salsa::db]
#[derive(Clone, Default)]
struct Db {
    storage: Storage<Self>,
}

#[salsa::db]
impl Database for Db {}

#[test]
#[ignore = "diagnostic scaling measurement; see docs/issues/cfg-variant-retention-runtime.md"]
fn native_variant_retention_scaling() {
    for chain in [false, true] {
        for count in [16, 32, 64, 128, 256] {
            let mut db = Db::default();
            let mut inputs = Vec::new();
            for _ in 0..count {
                let previous = if chain { inputs.last() } else { inputs.first() }.copied();
                inputs.push(Input::new(&db, Value(1), previous));
            }
            db.record_memo_layer();
            for (index, input) in inputs.iter().enumerate() {
                assert_eq!(
                    native(&db, *input),
                    if chain {
                        index + 1
                    } else {
                        usize::from(index > 0) + 1
                    }
                );
            }
            SERIALIZATIONS.store(0, Ordering::Relaxed);
            let start = Instant::now();
            <dyn Database>::keep_variants(&db);
            let elapsed = start.elapsed();
            let serializations = SERIALIZATIONS.load(Ordering::Relaxed);
            eprintln!(
                "native-retention chain={chain} count={count} elapsed={elapsed:?} serializations={serializations}"
            );
            let _ = db.end_memo_layer();
            assert_eq!(<dyn Database>::kept_idle_since(&db).len(), count);
        }
    }
}
