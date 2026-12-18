//! An ingredient saved as content-addressed chunks: it reads back as the map it was, a chunk the last
//! state had is linked and not written again, and a change moves only the chunks it is in.

use std::collections::BTreeMap;

use cordial::{CHUNKS, ChunkDir, ChunkError, ChunkReadError, chunked_reader, write_chunked};
use serde::Deserialize;

type Table = BTreeMap<u64, String>;

/// Dependency tables precede memos in Salsa's serialization order.
struct MemoEntries(Vec<(&'static str, String)>);

impl serde::Serialize for MemoEntries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

#[test]
fn dependency_tables_can_be_reused_without_putting_memos_before_appended_tables() {
    let dir = tempfile::tempdir().expect("a directory");
    let entries = MemoEntries(vec![
        ("universe", "x".repeat(2 << 20)),
        ("sets", "first sets".into()),
        ("universe+1", "more edges".into()),
        ("sets+1", "more sets".into()),
        ("memo", "a result".into()),
    ]);
    let mut chunks = ChunkDir::new(dir.path().join("none"), dir.path().join(CHUNKS))
        .expect("a directory");
    let saved = write_chunked(&entries, &mut chunks, &[]).expect("a map is chunked");
    let layout: Vec<_> = saved.chunks.iter()
        .map(|chunk| (chunk.first_key.as_str(), chunk.entries))
        .collect();
    assert_eq!(layout, [("universe", 2), ("universe+1", 2), ("memo", 1)]);
    let reader = chunked_reader(&dir.path().join(CHUNKS), saved.entries, &saved.chunks)
        .expect("chunks");
    let read = BTreeMap::<String, String>::deserialize(&mut rmp_serde::Deserializer::new(reader))
        .expect("tables and memos read back");
    assert_eq!(read.len(), entries.0.len());
    for (key, value) in entries.0 {
        assert_eq!(read[key], value);
    }
}

fn table(entries: u64) -> Table {
    (0..entries)
        .map(|key| (key, format!("the value of {key}")))
        .collect()
}

/// A state directory holding `table`, saved over `previous` (which may not exist).
fn save(
    table: &Table,
    previous: &std::path::Path,
    state: &std::path::Path,
) -> (cordial::Chunked, ChunkDir) {
    let mut chunks = ChunkDir::new(previous.join(CHUNKS), state.join(CHUNKS)).expect("a directory");
    let written = write_chunked(table, &mut chunks, &[]).expect("a map is chunked");
    (written, chunks)
}

fn read(state: &std::path::Path, saved: &cordial::Chunked) -> Table {
    let reader = chunked_reader(&state.join(CHUNKS), saved.entries, &saved.chunks).expect("chunks");
    Table::deserialize(&mut rmp_serde::Deserializer::new(reader)).expect("a map is read")
}

#[test]
fn a_map_reads_back_as_it_was_whatever_its_size() {
    // The sizes where the map header changes length: a fixed map, then 16 bits, then 32.
    for entries in [0, 1, 15, 16, 70, 65_535, 65_536, 70_000] {
        let dir = tempfile::tempdir().expect("a directory");
        let saved_table = table(entries);
        let (saved, _) = save(&saved_table, &dir.path().join("none"), dir.path());
        assert_eq!(saved.entries, entries);
        assert_eq!(read(dir.path(), &saved), saved_table, "{entries} entries");
    }
}

#[test]
fn what_the_last_state_had_is_linked_and_not_written() {
    let before = tempfile::tempdir().expect("a directory");
    let after = tempfile::tempdir().expect("a directory");
    let saved_table = table(5_000);
    let (first, written) = save(&saved_table, &before.path().join("none"), before.path());
    assert!(written.written > 1, "the map is more than one chunk");
    assert_eq!(written.linked, 0);

    let (second, again) = save(&saved_table, before.path(), after.path());
    assert_eq!(second.chunks, first.chunks, "the same chunks");
    assert_eq!(again.written, 0, "nothing was written");
    assert_eq!(again.linked, written.written);
    assert_eq!(read(after.path(), &second), saved_table);
}

#[test]
fn a_change_moves_only_the_chunks_it_is_in() {
    let before = tempfile::tempdir().expect("a directory");
    let after = tempfile::tempdir().expect("a directory");
    let mut changing = table(100_000);
    let (first, written) = save(&changing, &before.path().join("none"), before.path());
    let chunks = written.written;
    assert!(chunks >= 50, "{chunks} chunks to tell apart");

    // One value grows a great deal: where the chunks after it end does not depend on its size.
    changing.insert(12_345, "x".repeat(50_000));
    let (second, again) = save(&changing, before.path(), after.path());
    let differing = second
        .chunks
        .iter()
        .filter(|chunk| !first.chunks.contains(chunk))
        .count();
    assert!(differing <= 3, "{differing} chunks of {chunks} differ");
    assert_eq!(again.written as usize, differing);
    assert_eq!(read(after.path(), &second), changing);
}

/// What a cold save of `crate_modules_in_file` looked like: 511,506 entries of about 50 bytes, which cost 21 s. Each chunk is a file that is
/// hashed, probed for in two directories and created, so what a save costs follows how many chunks it makes, and chunks of 3 KB made
/// 8,000 of them for 27 MB. A chunk is at least this many bytes on average, whatever the entries in it are.
const MEAN_CHUNK_BYTES_AT_LEAST: u64 = 32 * 1024;

#[test]
fn entries_of_a_few_bytes_are_not_a_file_for_every_few_of_them() {
    let dir = tempfile::tempdir().expect("a directory");
    let small: BTreeMap<u64, Vec<u8>> = (0..200_000).map(|key| (key, vec![7; 36])).collect();
    let mut chunks = ChunkDir::new(dir.path().join("none").join(CHUNKS), dir.path().join(CHUNKS))
        .expect("a directory");
    let saved = write_chunked(&small, &mut chunks, &[]).expect("a map is chunked");
    let bytes: u64 = saved.chunks.iter().map(|chunk| chunk.bytes).sum();
    let mean = bytes / saved.chunks.len() as u64;
    assert!(
        mean >= MEAN_CHUNK_BYTES_AT_LEAST,
        "{} chunks of {bytes} bytes are {mean} bytes each, and each is a file made",
        saved.chunks.len()
    );
}

#[test]
fn where_the_time_of_a_chunk_went_is_counted() {
    let dir = tempfile::tempdir().expect("a directory");
    let (_, chunks) = save(&table(5_000), &dir.path().join("none"), dir.path());
    assert!(chunks.written > 0);
    // A chunk that is written was hashed, probed for and written, and none of that is nothing to count.
    let counted = chunks.micros;
    assert!(counted.hashing + counted.probing + counted.writing > 0, "{counted:?}");
    assert_eq!(counted.linking, 0, "nothing was linked");
}

#[test]
fn large_entries_are_chunks_of_their_own() {
    let dir = tempfile::tempdir().expect("a directory");
    let big: Table = (0..4)
        .map(|key| (key, "y".repeat(2 << 20) + &key.to_string()))
        .collect();
    let (saved, _) = save(&big, &dir.path().join("none"), dir.path());
    assert_eq!(saved.chunks.len(), 4);
    assert_eq!(read(dir.path(), &saved), big);
}

#[test]
fn something_that_is_not_a_map_is_refused_and_says_what_it_was() {
    let dir = tempfile::tempdir().expect("a directory");
    let mut chunks =
        ChunkDir::new(dir.path().join("none"), dir.path().join(CHUNKS)).expect("a directory");
    let error = write_chunked(&vec![1_u8, 2, 3], &mut chunks, &[]).expect_err("a sequence");
    assert!(
        matches!(error, ChunkError::NotAMap { found: "sequence" }),
        "{error}"
    );
}

#[test]
fn a_chunk_that_was_cut_short_is_found_out_before_it_is_read() {
    let dir = tempfile::tempdir().expect("a directory");
    let (saved, _) = save(&table(500), &dir.path().join("none"), dir.path());
    let victim = &saved.chunks[0];
    let path = dir.path().join(CHUNKS).join(&victim.hash);
    // The file is the chunk compressed, and it is that length that is known of it.
    let length = if victim.stored > 0 { victim.stored } else { victim.bytes };
    assert!(victim.stored > 0 && victim.stored < victim.bytes, "the chunk is saved compressed: {} of {}", victim.stored, victim.bytes);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_len(length - 1)
        .expect("truncate");
    let Err(error) = chunked_reader(&dir.path().join(CHUNKS), saved.entries, &saved.chunks) else {
        panic!("a short chunk is refused");
    };
    assert!(
        matches!(error, ChunkReadError::Length { found, expected, .. }
            if found + 1 == expected && expected == length),
        "{error}"
    );
}

/// A state from before chunks were compressed holds each as its own bytes, and its manifest says no length of a file but the chunk's.
#[test]
fn a_chunk_a_state_saved_before_they_were_compressed_still_reads() {
    let dir = tempfile::tempdir().expect("a directory");
    let saved_table = table(5_000);
    let (mut saved, _) = save(&saved_table, &dir.path().join("none"), dir.path());
    for chunk in &mut saved.chunks {
        let path = dir.path().join(CHUNKS).join(&chunk.hash);
        let own = zstd::stream::decode_all(std::fs::File::open(&path).expect("open")).expect("a compressed chunk");
        std::fs::write(&path, own).expect("written as it was");
        chunk.stored = 0;
    }
    assert_eq!(read(dir.path(), &saved), saved_table);
}

/// A compressed chunk that was changed without changing its length is not read as what it holds.
#[test]
fn a_compressed_chunk_that_was_changed_is_found_out_when_it_is_read() {
    let dir = tempfile::tempdir().expect("a directory");
    let (saved, _) = save(&table(5_000), &dir.path().join("none"), dir.path());
    let path = dir.path().join(CHUNKS).join(&saved.chunks[0].hash);
    let mut bytes = std::fs::read(&path).expect("read");
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    std::fs::write(&path, bytes).expect("changed");
    let reader = chunked_reader(&dir.path().join(CHUNKS), saved.entries, &saved.chunks).expect("the length is as it was");
    let read = Table::deserialize(&mut rmp_serde::Deserializer::new(reader));
    assert!(read.is_err(), "a changed chunk is an error, and not another map: {:?}", read.map(|table| table.len()));
}

/// A manifest is written as lists of fields, and the entry of a chunk in a state from before chunks were compressed is a list that ends before the length of its file.
#[test]
fn the_entry_of_a_chunk_in_an_older_manifest_reads_with_no_stored_length() {
    let older = rmp_serde::to_vec(&("a-hash".to_owned(), 12_u64, 3_u64, "the first key".to_owned(), 77_u64)).expect("written");
    let entry: cordial::ChunkEntry = rmp_serde::from_slice(&older).expect("an older entry reads");
    assert_eq!((entry.bytes, entry.entries, entry.first_key.as_str(), entry.keys, entry.stored), (12, 3, "the first key", 77, 0));
}
