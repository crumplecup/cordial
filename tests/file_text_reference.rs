//! Saved file text holds a length and hash. The host supplies it again before querying the
//! restored database; equal text preserves the revision and changed text invalidates readers.

use std::path::Path;

use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{FileContents, SourceDatabase};
use ra_ap_vfs::FileId;

const MARKER: &str = "pub fn a_marker_that_only_the_text_contains() {}\n";

/// The state as segments, with each file's bytes.
struct Saved {
    header: Vec<u8>,
    segments: Vec<(u32, Vec<u8>)>,
    files: Vec<u8>,
}

fn save(db: &mut RootDatabase) -> Saved {
    let mut header = Vec::new();
    let mut segments = Vec::new();
    <dyn salsa::Database>::save_segments::<rmp_serde::encode::Error>(
        db,
        |part| rmp_serde::encode::write(&mut header, part),
        |segment, part| {
            let mut bytes = Vec::new();
            rmp_serde::encode::write(&mut bytes, part)?;
            segments.push((segment.index, bytes));
            Ok(())
        },
    )
    .expect("a save to memory");
    let files = rmp_serde::to_vec(&db.files().dump()).expect("the files");
    Saved {
        header,
        segments,
        files,
    }
}

fn restore(saved: &Saved) -> RootDatabase {
    let mut db = RootDatabase::empty();
    let header: salsa::SegmentHeader = rmp_serde::from_slice(&saved.header).expect("a header");
    for (index, bytes) in &saved.segments {
        <dyn salsa::Database>::restore_segment(
            &mut db,
            &header,
            *index,
            &mut rmp_serde::Deserializer::new(bytes.as_slice()),
        )
        .expect("a segment");
    }
    <dyn salsa::Database>::finish_segments(&mut db, header);
    db.files()
        .restore(rmp_serde::from_slice(&saved.files).expect("the files"));
    db
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn revision(db: &RootDatabase) -> salsa::Revision {
    salsa::plumbing::ZalsaDatabase::zalsa(db).current_revision()
}

fn contents(db: &RootDatabase, file: FileId) -> FileContents {
    db.file_text(file).contents(db)
}

/// A database holding `MARKER` for file 0, which is on the disk at `path` when `on_disk`.
fn database(path: &Path, on_disk: bool) -> RootDatabase {
    let mut db = RootDatabase::empty();
    if on_disk {
        std::fs::write(path, MARKER).expect("a file");
    }
    db.set_file_text(FileId::from_raw(0), MARKER);
    db
}

#[test]
fn every_text_is_saved_as_length_and_hash_and_restored_unloaded() {
    let dir = tempfile::tempdir().expect("a directory");
    // In-memory text has the same persistence contract as text loaded from disk.
    for on_disk in [false, true] {
        let mut db = database(&dir.path().join("lib.rs"), on_disk);
        let hash = contents(&db, FileId::from_raw(0)).hash();
        let saved = save(&mut db);
        assert!(
            !saved
                .segments
                .iter()
                .any(|(_, bytes)| contains(bytes, MARKER))
        );
        let restored = restore(&saved);
        let text = contents(&restored, FileId::from_raw(0));
        assert!(!text.is_resident());
        assert_eq!(text.len(), MARKER.len());
        assert_eq!(text.hash(), hash);
        assert!(text.matches(MARKER));
    }
}

#[test]
fn a_load_of_unchanged_text_adopts_it_without_advancing_the_revision() {
    let dir = tempfile::tempdir().expect("a directory");
    let mut db = database(&dir.path().join("lib.rs"), true);
    let mut restored = restore(&save(&mut db));
    let before = revision(&restored);
    restored.set_file_text(FileId::from_raw(0), MARKER);
    assert_eq!(
        revision(&restored),
        before,
        "nothing that read it is invalidated"
    );
    let text = contents(&restored, FileId::from_raw(0));
    assert!(text.is_resident(), "the host supplied the restored text");
    assert_eq!(&*text.get(), MARKER);
}

#[test]
fn a_load_of_changed_text_invalidates_readers_even_at_the_same_length() {
    let dir = tempfile::tempdir().expect("a directory");
    for changed in [
        MARKER.replace("marker", "markes"),
        format!("{MARKER}// longer\n"),
    ] {
        let mut db = database(&dir.path().join("lib.rs"), true);
        let mut restored = restore(&save(&mut db));
        let before = revision(&restored);
        restored.set_file_text(FileId::from_raw(0), &changed);
        assert!(revision(&restored) > before);
        assert_eq!(&*contents(&restored, FileId::from_raw(0)).get(), changed);
    }
}

#[test]
#[should_panic(expected = "no source to read it from")]
fn restored_text_must_be_supplied_by_the_host_before_it_is_read() {
    let dir = tempfile::tempdir().expect("a directory");
    let mut db = database(&dir.path().join("lib.rs"), true);
    let restored = restore(&save(&mut db));
    contents(&restored, FileId::from_raw(0)).get();
}

#[test]
fn library_text_can_still_be_dropped_and_reloaded_during_a_session() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("lib.rs");
    let db = database(&path, true);
    let text = contents(&db, FileId::from_raw(0));
    assert_eq!(text.make_cold(path), MARKER.len());
    assert!(!text.is_resident());
    assert_eq!(&*text.get(), MARKER);
}
