//! Restore a small native database with its original file and crate identities.

use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::SourceDatabase;

pub(super) fn restored(db: &mut RootDatabase) -> RootDatabase {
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
    .expect("the native fixture saves");
    let files = rmp_serde::to_vec(&db.files().dump()).expect("the file identities encode");
    let crates = rmp_serde::to_vec(&db.crates_map().dump()).expect("the crate identities encode");
    let mut restored = RootDatabase::empty();
    let scratch = RootDatabase::empty();
    ra_ap_hir::attach_db(&scratch, || {
        let header: salsa::SegmentHeader =
            rmp_serde::from_slice(&header).expect("the header decodes");
        for (index, bytes) in segments {
            <dyn salsa::Database>::restore_segment(
                &mut restored,
                &header,
                index,
                &mut rmp_serde::Deserializer::new(bytes.as_slice()),
            )
            .expect("the native segment restores");
        }
        <dyn salsa::Database>::finish_segments(&mut restored, header);
    });
    restored
        .files()
        .restore(rmp_serde::from_slice(&files).expect("the file identities decode"));
    restored
        .crates_map()
        .restore(rmp_serde::from_slice(&crates).expect("the crate identities decode"));
    let source: &dyn ra_ap_ide_db::base_db::SourceDatabase = &restored;
    let _ = ra_ap_ide_db::base_db::SourceDatabase::zalsa_register_downcaster(source);
    <dyn salsa::Database>::init_view_casters(&restored);
    restored
}
