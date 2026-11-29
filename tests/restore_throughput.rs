//! Reading a chunked ingredient back costs what decoding it costs, not what asking for each field of it costs.
//!
//! A restored run of cordial on itself spent 93 s decoding 1.26 GB. A decoder asks for a few bytes at a time, so a reader that does its
//! bookkeeping on every call (the header, the open chunk, the next one) is paid for hundreds of millions of times. This holds a reader's
//! decode to within a small factor of decoding the same bytes from memory, and fails for one that is not buffered.

use std::collections::BTreeMap;

use cordial::{CHUNKS, ChunkDir, chunked_reader, write_chunked};
use serde::Deserialize;

fn decode(reader: impl std::io::Read) -> (usize, u128) {
    let started = std::time::Instant::now();
    let table = BTreeMap::<u64, Vec<u8>>::deserialize(&mut rmp_serde::Deserializer::new(reader)).expect("a map is read");
    (table.len(), started.elapsed().as_micros())
}

#[test]
fn a_chunked_map_decodes_about_as_fast_as_the_same_bytes_in_memory() {
    let table: BTreeMap<u64, Vec<u8>> = (0..200_000).map(|key| (key, vec![(key % 251) as u8; 40])).collect();
    let dir = tempfile::tempdir().expect("a directory");
    let mut chunks = ChunkDir::new(dir.path().join("none").join(CHUNKS), dir.path().join(CHUNKS)).expect("a directory");
    let saved = write_chunked(&table, &mut chunks, &[]).expect("a map is chunked");
    let open = || chunked_reader(&dir.path().join(CHUNKS), saved.entries, &saved.chunks).expect("chunks");
    let mut whole = Vec::new();
    std::io::Read::read_to_end(&mut open(), &mut whole).expect("read");

    // Best of three of each, so that a busy machine does not decide it.
    let from_memory = (0..3).map(|_| decode(std::io::Cursor::new(&whole)).1).min().expect("a run");
    let chunked = (0..3).map(|_| decode(open())).map(|(len, micros)| {
        assert_eq!(len, table.len(), "the whole map is read back");
        micros
    }).min().expect("a run");
    assert!(
        chunked * 2 <= from_memory * 3,
        "decoding from the chunks took {chunked} us, from memory {from_memory} us: the reader costs more than the decoding"
    );
}
