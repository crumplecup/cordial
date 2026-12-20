//! Apply evidence must belong to one file snapshot, including after IR restore.
#![cfg(feature = "tracing")]

use std::path::Path;

pub use cordial::{
    ATTR_SOURCE_TRACING_INVENTORY, CordialError, CordialResult, IrView, QueryBuilder,
};
use cordial::{CrateIr, FileSpan, NodeKind, NodeWeight};

mod objects {
    pub use cordial::SourceSpan;
}

// Exercise the production reconciliation boundary without Cargo or native loading.
#[path = "../src/etiquettes/tracing/apply/ir/snapshot.rs"]
mod snapshot;

fn module(
    ir: &mut CrateIr,
    path: &str,
    inventory_digest: u8,
    attribute_digest: Option<u8>,
) -> CordialResult<()> {
    let id = ir.insert_node(NodeWeight::new(NodeKind::Module).with_span(FileSpan::new(path, 1, 1)));
    ir.set_attr(
        id,
        ATTR_SOURCE_TRACING_INVENTORY,
        serde_json::json!({
            "source_digest": vec![inventory_digest; 32], "functions": []
        }),
    )?;
    if let Some(digest) = attribute_digest {
        ir.set_attr(
            id,
            cordial::ATTR_SOURCE_FILE_ATTRIBUTES,
            serde_json::json!({
                "source_digest": vec![digest; 32], "insert_at": 0,
                "lints": { "forbid_unsafe_code": false, "missing_docs_at_least_warn": false },
                "assume_specification": false, "items": []
            }),
        )?;
    }
    Ok(())
}

#[test]
fn matching_empty_inventories_allow_a_snapshot() -> CordialResult<()> {
    let mut ir = CrateIr::new("fixture");
    module(&mut ir, "/fixture/lib.rs", 1, Some(1))?;
    module(&mut ir, "/fixture/lib.rs", 1, Some(1))?;
    assert_eq!(
        snapshot::source_digest(&ir, Path::new("/fixture/lib.rs"))?,
        [1; 32]
    );
    Ok(())
}

#[test]
fn attribute_locations_cannot_use_another_snapshot() -> CordialResult<()> {
    let mut ir = CrateIr::new("fixture");
    module(&mut ir, "/fixture/lib.rs", 1, Some(2))?;
    assert!(snapshot::source_digest(&ir, Path::new("/fixture/lib.rs")).is_err());
    Ok(())
}

#[test]
fn conflicting_module_projections_cannot_select_the_first_digest() -> CordialResult<()> {
    for digests in [[1, 2], [2, 1]] {
        let mut ir = CrateIr::new("fixture");
        for digest in digests {
            module(&mut ir, "/fixture/lib.rs", digest, Some(digest))?;
        }
        assert!(snapshot::source_digest(&ir, Path::new("/fixture/lib.rs")).is_err());
    }
    Ok(())
}

#[test]
fn missing_attribute_collection_is_not_an_empty_inventory() -> CordialResult<()> {
    let mut ir = CrateIr::new("fixture");
    module(&mut ir, "/fixture/lib.rs", 1, None)?;
    assert!(snapshot::source_digest(&ir, Path::new("/fixture/lib.rs")).is_err());
    Ok(())
}

#[test]
fn identical_leaf_paths_in_other_owners_are_separate() -> CordialResult<()> {
    let mut ir = CrateIr::new("fixture");
    module(&mut ir, "/left/lib.rs", 1, Some(1))?;
    module(&mut ir, "/right/lib.rs", 2, Some(2))?;
    assert_eq!(
        snapshot::source_digest(&ir, Path::new("/left/lib.rs"))?,
        [1; 32]
    );
    assert_eq!(
        snapshot::source_digest(&ir, Path::new("/right/lib.rs"))?,
        [2; 32]
    );
    assert!(snapshot::source_digest(&ir, Path::new("/missing/lib.rs")).is_err());
    Ok(())
}

#[test]
fn restored_ir_must_reestablish_matching_evidence() -> CordialResult<()> {
    let mut ir = CrateIr::new("fixture");
    module(&mut ir, "/fixture/lib.rs", 1, Some(2))?;
    let encoded = serde_json::to_vec(&ir.snapshot()?)?;
    let restored = CrateIr::from_snapshot(serde_json::from_slice(&encoded)?)?;
    assert!(snapshot::source_digest(&restored, Path::new("/fixture/lib.rs")).is_err());
    Ok(())
}
