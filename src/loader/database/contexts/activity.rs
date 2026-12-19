//! Which functions are active in which contexts, gathered over the whole pass and written once.
//!
//! A function's activity is the list of the contexts it is active in, kept on its node as one attribute. Writing it as each context goes read the
//! list back from the graph, added the context and wrote it again for every function of every context: the work for one function grew with the
//! number of contexts, and the sum of it with their square. The pass gathers what each context says, and writes each list once, at its end.
//! The same goes for which functions a file has that the ordinary build has too: it is a fact of the file and not of the context, so a file
//! a context cannot change is scanned for them once, and each later context takes the list.

use crate::{CordialResult, CrateIr, NodeId, SemanticContextFunction};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// What the contexts said of the activity of the functions, until it is written.
#[derive(Default)]
pub(super) struct Activity {
    /// The contexts each function is active in, in the order they were said.
    said: HashMap<NodeId, Vec<u32>>,
    /// The functions of a file that the ordinary build has too, once the file was scanned for them.
    ordinary_in: HashMap<PathBuf, Vec<(NodeId, crate::SemanticItemId)>>,
    /// What each context said of the functions whose facts it changes, in the order they were said: written like the activity, for the same reason.
    facts: HashMap<NodeId, Vec<SemanticContextFunction>>,
    /// How many times a function was said to be active, and how many files were scanned for their functions.
    pushes: u64,
    scans: u64,
}

impl Activity {
    /// Say that `node` is active in the context at `index`.
    pub(super) fn push(&mut self, node: NodeId, index: u32) {
        self.said.entry(node).or_default().push(index);
        self.pushes += 1;
    }

    /// Say what a context makes of the facts of `node`.
    pub(super) fn push_facts(&mut self, node: NodeId, entry: SemanticContextFunction) {
        self.facts.entry(node).or_default().push(entry);
    }

    /// The cached ordinary definitions of a file, when an earlier read found them.
    pub(super) fn ordinary(&self, path: &Path) -> Option<&[(NodeId, crate::SemanticItemId)]> {
        self.ordinary_in.get(path).map(Vec::as_slice)
    }

    /// Keep the functions of `path` that the ordinary build has, as found by a scan of the file.
    pub(super) fn keep(&mut self, path: &Path, nodes: Vec<(NodeId, crate::SemanticItemId)>) {
        self.scans += 1;
        self.ordinary_in.insert(path.to_path_buf(), nodes);
    }

    /// Activate cached ordinary definitions without copying earlier activity.
    pub(super) fn activate_ordinary<'a>(
        &'a mut self,
        known: &'a Self,
        path: &Path,
        index: u32,
    ) -> &'a [(NodeId, crate::SemanticItemId)] {
        let nodes = self.ordinary_in.get(path).or_else(|| known.ordinary_in.get(path))
            .map(Vec::as_slice).unwrap_or_default();
        for (node, _) in nodes {
            self.said.entry(*node).or_default().push(index);
        }
        self.pushes += nodes.len() as u64;
        nodes
    }

    /// Add only the contributions returned by a completed context read.
    pub(super) fn merge(&mut self, other: Self) {
        for (node, indexes) in other.said {
            self.said.entry(node).or_default().extend(indexes);
        }
        for (node, facts) in other.facts {
            self.facts.entry(node).or_default().extend(facts);
        }
        self.ordinary_in.extend(other.ordinary_in);
        self.pushes += other.pushes;
        self.scans += other.scans;
    }

    /// Write what was said to the graph, adding to what a node has, and say what it took.
    pub(super) fn write(&mut self, graph: &mut CrateIr) -> CordialResult<()> {
        let said = std::mem::take(&mut self.said);
        let nodes = said.len() as u64;
        for (node, indexes) in said {
            let mut active: Vec<u32> = crate::IrView::node(graph, node)
                .and_then(|node| node.attr(crate::ATTR_SEMANTIC_ACTIVITY))
                .map(<Vec<u32> as serde::Deserialize>::deserialize)
                .transpose()?
                .unwrap_or_default();
            active.extend(indexes);
            graph.set_attr(node, crate::ATTR_SEMANTIC_ACTIVITY, serde_json::to_value(active)?)?;
        }
        let facts = std::mem::take(&mut self.facts);
        let with_facts = facts.len() as u64;
        for (node, said) in facts {
            let mut entries = crate::IrView::semantic_context_functions(graph, node)?;
            entries.extend(said);
            graph.set_attr(node, crate::ATTR_SEMANTIC_CONTEXT_FUNCTIONS, serde_json::to_value(entries)?)?;
        }
        tracing::info!(
            target: "cordial::semantic::activity",
            with_facts,
            written = nodes,
            said = std::mem::take(&mut self.pushes),
            scans = self.scans,
            "the activity of the functions was written"
        );
        Ok(())
    }
}
