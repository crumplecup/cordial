//! A tracked function's memos that were read after a restore, and did not change, are saved as the chunk the last state had.
//!
//! An incremental run reads nearly every memo it restored (the verification asks, and the queries that use them), and a one-token
//! edit changes a few. The record of that run showed 9,423 of 59,900 chunks taken from the last state without encoding them, and
//! the rest encoded again and found to be the bytes the last state had: about 14 s of the save. A memo that was only read is the
//! one the state held; the chunk it is in is not encoded again.

use salsa::{Database, Setter, Storage};

const KEYS: usize = 100;
const CHUNK: usize = 10;
/// The key whose memo reads the source, so that the change below runs this memo again and no other.
const CHANGING: usize = 7;

#[salsa::input(persist, singleton)]
struct Source {
    #[returns(copy)]
    value: usize,
}

#[salsa::interned(persist)]
struct Key<'db> {
    n: usize,
}

#[salsa::db]
#[derive(Clone, Default)]
struct Db {
    storage: Storage<Self>,
}

#[salsa::db]
impl Database for Db {}

#[salsa::tracked(returns(ref), persist)]
fn derived<'db>(db: &'db dyn Database, key: Key<'db>) -> String {
    let n = *key.n(db);
    if n == CHANGING {
        format!("{n}:{}", Source::get(db).value(db))
    } else {
        format!("{n}:fixed")
    }
}

#[salsa::tracked(returns(ref))]
fn keys(db: &dyn Database) -> Vec<Key<'_>> {
    (0..KEYS).map(|n| Key::new(db, n)).collect()
}

/// Every memo asked for, as the queries of a run that uses what it restored do.
fn read_all(db: &Db) {
    for key in keys(db) {
        derived(db, *key);
    }
}

/// The entries of a map in the order they were written: what a chunk is cut from.
struct Ordered(Vec<(String, serde_json::Value)>);

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> serde::de::Visitor<'de> for Entries {
            type Value = Ordered;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a map")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Ordered, M::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, serde_json::Value>()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        deserializer.deserialize_map(Entries)
    }
}

struct Saved {
    header: String,
    segments: Vec<(salsa::Segment, String)>,
}

fn save(db: &mut Db) -> Saved {
    <dyn Database>::verify_persisted_memos(db);
    let mut header = String::new();
    let mut segments = Vec::new();
    <dyn Database>::save_segments(
        db,
        |part| {
            header = serde_json::to_string(part)?;
            Ok::<(), serde_json::Error>(())
        },
        |segment, part| {
            segments.push((segment, serde_json::to_string(part)?));
            Ok(())
        },
    )
    .expect("the database is saved");
    Saved { header, segments }
}

fn restore(saved: &Saved) -> Db {
    let mut db = Db::default();
    let header: salsa::SegmentHeader = serde_json::from_str(&saved.header).expect("the header reads back");
    for (segment, text) in &saved.segments {
        <dyn Database>::restore_segment(&mut db, &header, segment.index, &mut serde_json::Deserializer::from_str(text))
            .expect("the ingredient is restored");
    }
    <dyn Database>::finish_segments(&mut db, header);
    db
}

fn plan_of(entries: &Ordered) -> Vec<salsa::PlannedChunk> {
    entries
        .0
        .chunks(CHUNK)
        .map(|chunk| salsa::PlannedChunk {
            first_key: chunk[0].0.clone(),
            entries: chunk.len() as u64,
            keys: salsa::key_digest(chunk.iter().map(|(key, _)| key.as_str())),
        })
        .collect()
}

/// How the entries of `derived` were saved: how many are markers for a chunk of the last state, and how many are encoded.
fn markers_and_written(saved: &Saved) -> (usize, usize) {
    let (_, text) = saved
        .segments
        .iter()
        .find(|(segment, _)| segment.name.contains("derived"))
        .expect("the memos are saved");
    let entries: Ordered = serde_json::from_str(text).expect("the entries read back");
    let markers = entries.0.iter().filter(|(key, _)| key.starts_with(salsa::REUSED_PREFIX)).count();
    (markers, entries.0.len() - markers - 2)
}

#[test]
fn memos_that_were_read_after_a_restore_and_did_not_change_are_not_encoded_again() {
    let mut db = Db::default();
    Source::new(&db, 1);
    read_all(&db);
    let first = save(&mut db);
    let (segment, text) = first
        .segments
        .iter()
        .find(|(segment, _)| segment.name.contains("derived"))
        .expect("the memos are saved");
    let entries: Ordered = serde_json::from_str(text).expect("the entries read back");
    // Two entries of an ingredient are not memos: the edges the memos refer to, and the sets of them.
    assert_eq!(entries.0.len() - 2, KEYS, "not vacuous: every key has a memo");
    let (index, plan) = (segment.index, plan_of(&Ordered(entries.0.into_iter().skip(2).collect())));

    // Restored, the source written, and every memo asked for: the one that reads the source runs again, and the rest are verified.
    let mut restored = restore(&first);
    Source::get(&restored).set_value(&mut restored).to(2);
    read_all(&restored);
    <dyn Database>::set_chunk_plan(&mut restored, vec![(index, plan)]);
    let second = save(&mut restored);

    assert_eq!(
        markers_and_written(&second),
        (KEYS / CHUNK - 1, CHUNK),
        "the nine chunks none of whose memos changed are markers, and the chunk with the memo that ran again is encoded"
    );
}
