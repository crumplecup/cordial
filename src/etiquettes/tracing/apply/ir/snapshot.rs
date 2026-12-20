//! Reconcile the file identities before issuing located tracing edit evidence.

use std::path::Path;

use crate::objects::SourceSpan;
use crate::{CordialError, CordialResult, IrView, QueryBuilder};

/// Every projection of this file must describe the same captured bytes.
#[tracing::instrument(level = "debug", skip(view), err(level = "warn"))]
pub(super) fn source_digest(view: &dyn IrView, path: &Path) -> CordialResult<[u8; 32]> {
    let missing =
        || CordialError::workspace_source_facts_missing("matching tracing apply snapshots");
    let mut digest = None;
    for node in view.nodes_matching(
        &QueryBuilder::new()
            .has_attr(crate::ATTR_SOURCE_TRACING_INVENTORY)
            .build(),
    ) {
        if !node
            .weight()
            .span()
            .as_ref()
            .is_some_and(|span| span.file() == path)
        {
            continue;
        }
        let inventory = view
            .source_tracing_inventory(node.id())?
            .ok_or_else(missing)?;
        let attributes = view
            .source_file_attributes(node.id())?
            .ok_or_else(missing)?;
        let observed = inventory.source_digest();
        if attributes.source_digest() != observed
            || digest.is_some_and(|previous| previous != observed)
        {
            return Err(missing());
        }
        digest = Some(observed);
    }
    digest.ok_or_else(missing)
}
