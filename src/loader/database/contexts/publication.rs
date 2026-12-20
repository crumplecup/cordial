//! Owned context contributions, published after the native read completes.
//!
//! No native handles or database access are needed to publish. Preparing the
//! attribute values can fail before any graph writes; graph publication itself
//! still uses the graph's fallible mutation API.

use super::activity::Activity;
use super::phase::RetainedContext;
use crate::{
    CordialResult, CrateIr, FunctionLocation, NodeId, SemanticContextKey, SourceContextAttributes,
    TraitImplementation,
};
use std::collections::{BTreeMap, BTreeSet};

/// The graph and activity facts returned by one context harvest.
#[derive(Default)]
pub(super) struct Harvest {
    pub(super) activity: Activity,
    pub(super) attributes: BTreeMap<NodeId, Vec<SourceContextAttributes>>,
    pub(super) implementations: BTreeMap<NodeId, TraitImplementation>,
    pub(super) calls: BTreeSet<(NodeId, NodeId)>,
    pub(super) external: BTreeMap<NodeId, BTreeSet<FunctionLocation>>,
}

impl<R> RetainedContext<(Harvest, R)> {
    /// Consume a retained harvest, publishing with its phase's context. Return
    /// the remaining planning and diagnostics only after graph publication.
    #[tracing::instrument(level = "trace", skip_all, err(level = "warn"))]
    pub(super) fn publish(self, graph: &mut CrateIr, activity: &mut Activity) -> CordialResult<R> {
        self.publish_with(|context, (batch, result)| {
            batch.publish(graph, activity, context)?;
            Ok(result)
        })
    }
}

impl Harvest {
    /// Publish a completed read, extending earlier contexts' portable evidence.
    fn publish(
        self,
        graph: &mut CrateIr,
        activity: &mut Activity,
        context: &SemanticContextKey,
    ) -> CordialResult<()> {
        // Decode and serialize every attribute before changing the graph. A
        // malformed earlier attribute must not publish a prefix of this batch.
        let mut attributes = Vec::new();
        for (node, entries) in self.attributes {
            let mut known = crate::IrView::source_context_attributes(graph, node)?;
            known.extend(entries);
            attributes.push((
                node,
                crate::ATTR_SOURCE_CONTEXT_ATTRIBUTES,
                serde_json::to_value(known)?,
            ));
        }
        for (node, implementation) in self.implementations {
            attributes.push((
                node,
                crate::ATTR_TRAIT_IMPLEMENTATION,
                serde_json::to_value(implementation)?,
            ));
        }
        for (node, locations) in self.external {
            let mut calls = crate::IrView::external_calls(graph, node)?;
            calls.extend(
                locations
                    .into_iter()
                    .map(|location| crate::ExternalCall::new(location, Some(context.clone()))),
            );
            attributes.push((
                node,
                crate::ATTR_EXTERNAL_CALLS,
                serde_json::to_value(calls)?,
            ));
        }
        for (node, key, value) in attributes {
            graph.set_attr(node, key, value)?;
        }
        for (caller, callee) in self.calls {
            graph.insert_context_call(caller, callee, context.clone())?;
        }
        activity.merge(self.activity);
        Ok(())
    }
}
