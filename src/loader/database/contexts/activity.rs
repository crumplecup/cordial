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

    /// Whether the functions of `path` that the ordinary build has are known.
    pub(super) fn knows(&self, path: &Path) -> bool {
        self.ordinary_in.contains_key(path)
    }

    /// Keep the functions of `path` that the ordinary build has, as found by a scan of the file.
    pub(super) fn keep(&mut self, path: &Path, nodes: Vec<(NodeId, crate::SemanticItemId)>) {
        self.scans += 1;
        self.ordinary_in.insert(path.to_path_buf(), nodes);
    }

    /// Say that the functions of `path` that the ordinary build has are active in the context at `index`; how many there are.
    pub(super) fn push_file(&mut self, path: &Path, index: u32) -> usize {
        let Some(nodes) = self.ordinary_in.get(path) else {
            return 0;
        };
        for (node, _) in nodes {
            self.said.entry(*node).or_default().push(index);
        }
        self.pushes += nodes.len() as u64;
        nodes.len()
    }

    /// The functions of `path` that the ordinary build has, each by the identity its facts give it and by its node: what a call into the file is resolved to.
    pub(super) fn definitions_in(&self, path: &Path) -> impl Iterator<Item = (crate::SemanticItemId, NodeId)> + '_ {
        self.ordinary_in.get(path).into_iter().flatten().map(|(node, definition)| (*definition, *node))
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
