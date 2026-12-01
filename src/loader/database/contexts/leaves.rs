//! The leaf pass: integration-test binaries read off the library.
//!
//! A test binary consumes the library and nothing consumes it. Its `#[test]`
//! functions are active only under the `test` cfg, so the pass reads each leaf
//! function's calls from the context's copied crates. The ordinary build's
//! inputs stay unchanged. Nothing here adds a node to the library's graph.

use super::plan::{Covered, asked};
use crate::loader::database::{
    SourceDatabase,
    populate::expanded_definition,
    queries::evidence_of,
};
use crate::{CordialResult, CrateIr, FunctionLocation, LeafFunction, SemanticContextKey};
use ra_ap_hir::{Semantics, attach_db};
use ra_ap_syntax::{AstNode, ast, ast::HasName};
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;

use tracing::instrument;

/// Where the loop over the leaf files' contexts has got to, as another process can take it up from.
#[derive(serde::Serialize, serde::Deserialize)]
struct LeavesState {
    leaves: Vec<LeafFunction>,
    seen: Vec<SemanticContextKey>,
    queue: Vec<SemanticContextKey>,
    covered: Vec<(String, super::plan::Clause)>,
}

impl SourceDatabase {
    /// Read the crate's observability inventory again in the cfg context the
    /// database is in and add it to the one the ordinary build produced, so a
    /// print or event in code only this context activates is seen.
    #[instrument(level = "debug", skip_all, err(level = "warn"))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(in crate::loader::database) fn merge_context_observability(
        &self,
        graph: &mut CrateIr,
        context: &crate::ContextCrates,
        unchanged: &dyn Fn(&std::path::Path, ra_ap_ide_db::base_db::FileId) -> bool,
    ) -> CordialResult<()> {
        use crate::IrView;
        let mut inventory = graph.source_observability()?;
        let seen = {
            let _project = crate::Segment::begin("project");
            self.project_observability(inventory.crate_root(), Some(context), unchanged)?
        };
        let _merge = crate::Segment::begin("merge");
        inventory.merge_context(seen);
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_OBSERVABILITY,
            serde_json::to_value(inventory)?,
        )
    }

    /// Record, under `ATTR_LEAF_FUNCTIONS`, what each function of the crate's
    /// integration-test files calls.
    #[instrument(level = "debug", skip_all, err(level = "warn"))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(in crate::loader::database) fn project_leaves(
        &mut self,
        graph: &mut CrateIr,
        session: Option<&mut super::flip::FlipSession>,
    ) -> CordialResult<()> {
        let files = leaf_files(graph)?;
        let mut leaves: Vec<LeafFunction> = Vec::new();
        if !files.is_empty() {
            let read = self.read_leaf_contexts(&files, &mut leaves, session);
            read?;
        }
        graph.set_attr(
            graph.root(),
            crate::ATTR_LEAF_FUNCTIONS,
            serde_json::to_value(leaves)?,
        )
    }

    /// Read the leaf files under the `test` cfg and under every context their own
    /// gates ask for. A leaf function gated by a feature or another cfg is active
    /// only where that gate holds, and the gates are taken one clause at a time:
    /// merging them, as the library's planning does, can set one atom both ways
    /// for a file that needs it on. Repeats until no gate asks for more.
    #[instrument(level = "debug", skip(self, files, leaves, session), err(level = "warn"))]
    #[hotpath::measure]
    fn read_leaf_contexts(
        &mut self,
        files: &[PathBuf],
        leaves: &mut Vec<LeafFunction>,
        session: Option<&mut super::flip::FlipSession>,
    ) -> CordialResult<()> {
        let mut only = BTreeSet::new();
        for path in files {
            only.insert(self.file_id(path)?);
        }
        let base = SemanticContextKey::enabling(["test"]);
        // The session is the caller's when this goes on from the contexts pass, and this stage's own when it does not.
        let mut own = None;
        let session = match session {
            Some(session) => session,
            None => own.insert(self.begin_session(files)),
        };
        let super::flip::FlipSession { cfgs, run } = session;
        let cfgs = &*cfgs;
        let mut covered = Covered::default();
        let mut seen = vec![base.clone()];
        let mut queue = VecDeque::from([base.clone()]);
        // A process that takes up a run goes on from the leaf contexts an earlier one read.
        if let Some(state) = self
            .leaves_progress()
            .and_then(|bytes| serde_json::from_slice::<LeavesState>(&bytes).ok())
        {
            tracing::info!(
                target: "cordial::semantic::leaves",
                read = state.seen.len() - state.queue.len(),
                queued = state.queue.len(),
                "the leaf contexts are taken up from an earlier process"
            );
            *leaves = state.leaves;
            seen = state.seen;
            queue = state.queue.into_iter().collect();
            covered = Covered::from_paths(state.covered, &|path| {
                self.file_id(std::path::Path::new(path)).ok()
            });
        }
        let mut outcome = Ok(());
        let mut current = SemanticContextKey::ordinary();
        while let Some(context) = next_leaf_context(&mut queue, Some(&current)) {
            current = context.clone();
            let _leaf = crate::Segment::begin("leaf");
            let stage = std::time::Instant::now();
            let enter = crate::Segment::begin("enter");
            let added = self.flip_context(cfgs, &context);
            let entered = stage.elapsed();
            drop(enter);
            let stage = std::time::Instant::now();
            let read = crate::Segment::begin("read");
            let mut found = Vec::new();
            outcome = self.read_leaves(files, &added, &mut found);
            drop(read);
            tracing::info!(
                target: "cordial::semantic::leaves",
                %context,
                found = found.len(),
                entered_ms = entered.as_millis() as u64,
                read_ms = stage.elapsed().as_millis() as u64,
                "leaf context read"
            );
            merge(leaves, found);
            if outcome.is_err() {
                self.end_context("failed leaf context", cfgs, run.as_mut());
                break;
            }
            for next in asked(
                &self.db,
                &context,
                &mut covered,
                Some(&only),
                &added.crate_set(),
                &added.originals(),
            ) {
                if !seen.contains(&next) {
                    seen.push(next.clone());
                    queue.push_back(next);
                }
            }
            // Planning and persistence preparation finish before eviction.
            let end = crate::Segment::begin("end");
            self.end_context("leaf context", cfgs, run.as_mut());
            drop(end);
            // What a process that takes up the run needs to go on from here is kept, and the
            // process ends here if it is the kind that does.
            let _kept = crate::Segment::begin("kept");
            let state = LeavesState {
                leaves: leaves.clone(),
                seen: seen.clone(),
                queue: queue.iter().cloned().collect(),
                covered: covered.by_path(&|file| Some(self.vfs.file_path(file).to_string())),
            };
            if let Ok(bytes) = serde_json::to_vec(&state) {
                self.keep_progress(
                    "leaves",
                    &bytes,
                    &format!("leaf-context-{}", seen.len() - queue.len()),
                );
            }
        }
        if let Some(own) = own {
            self.finish_session(own);
        }
        outcome
    }

    #[instrument(level = "debug", skip(self, files, leaves), err(level = "warn"))]
    #[hotpath::measure]
    fn read_leaves(
        &self,
        files: &[PathBuf],
        context: &crate::ContextCrates,
        leaves: &mut Vec<LeafFunction>,
    ) -> CordialResult<()> {
        attach_db(&self.db, || {
            let sema = Semantics::new(&self.db);
            let roots = self
                .projection_context()?
                .packages()
                .iter()
                .map(|package| package.root().clone())
                .collect();
            let locator = super::super::external::Locator::new(&self.db, roots);
            // Each context is a new cfg, so none of the results are computed yet:
            // evaluate the leaf functions together, then read them below.
            let finding = std::time::Instant::now();
            let mut definitions = Vec::new();
            for path in files {
                let Some(file) = context.file_for(self.file_id(path)?) else {
                    continue;
                };
                let tree = sema.parse(sema.attach_first_edition(file));
                definitions.extend(
                    tree.syntax()
                        .descendants()
                        .filter_map(ast::Fn::cast)
                        .filter_map(|function| {
                            sema.to_def(&function)
                                .or_else(|| expanded_definition(&sema, &function))
                        }),
                );
            }
            let finding = finding.elapsed();
            let priming = std::time::Instant::now();
            self.prime_functions("leaf files", &definitions);
            let priming = priming.elapsed();
            let reading = std::time::Instant::now();
            for path in files {
                let Some(file) = context.file_for(self.file_id(path)?) else {
                    continue;
                };
                let tree = sema.parse(sema.attach_first_edition(file));
                for function in tree.syntax().descendants().filter_map(ast::Fn::cast) {
                    let Some(definition) = sema
                        .to_def(&function)
                        .or_else(|| expanded_definition(&sema, &function))
                    else {
                        tracing::debug!(
                            target: "cordial::semantic::leaves",
                            file = %path.display(),
                            function = function.name().map(|name| name.to_string()).unwrap_or_default(),
                            "leaf function with no definition under the test cfg"
                        );
                        continue;
                    };
                    let Some(facts) = evidence_of(&self.db, definition).as_ref() else {
                        continue;
                    };
                    let callees = facts
                        .calls()
                        .iter()
                        .filter_map(|call| call.callee().clone())
                        .collect();
                    let called = facts
                        .calls()
                        .iter()
                        .filter_map(|call| match call.target() {
                            crate::SemanticCallTarget::Function(id) => locator.locate(*id),
                            _ => None,
                        })
                        .collect();
                    let start = u32::from(function.syntax().text_range().start());
                    leaves.push(LeafFunction::new(
                        FunctionLocation::new(path.clone(), start),
                        callees,
                        called,
                    ));
                }
            }
            let micros = |time: std::time::Duration| u64::try_from(time.as_micros()).unwrap_or(u64::MAX);
            tracing::info!(
                target: "cordial::semantic::leaves",
                definitions_micros = micros(finding),
                prime_micros = micros(priming),
                facts_micros = micros(reading.elapsed()),
                "what reading the functions of a leaf context took: finding the definitions, asking for their evidence together, and reading it"
            );
            Ok(())
        })
    }
}

/// The next leaf context: the one fewest atoms from `current` when the crates are flipped, else the first.
fn next_leaf_context(
    queue: &mut VecDeque<SemanticContextKey>,
    current: Option<&SemanticContextKey>,
) -> Option<SemanticContextKey> {
    let Some(current) = current else {
        return queue.pop_front();
    };
    let nearest = queue
        .iter()
        .enumerate()
        .min_by_key(|(_, context)| current.atoms_apart(context))
        .map(|(index, _)| index)?;
    queue.remove(nearest)
}

/// Add `found` to `leaves`, joining a function seen in more than one context.
#[instrument(level = "trace", skip_all)]
fn merge(leaves: &mut Vec<LeafFunction>, found: Vec<LeafFunction>) {
    for leaf in found {
        match leaves
            .iter_mut()
            .find(|known| known.location() == leaf.location())
        {
            Some(known) => {
                let mut callees = known.callees().clone();
                let mut called = known.called().clone();
                for callee in leaf.callees() {
                    if !callees.contains(callee) {
                        callees.push(callee.clone());
                    }
                }
                for location in leaf.called() {
                    if !called.contains(location) {
                        called.push(location.clone());
                    }
                }
                *known = LeafFunction::new(known.location().clone(), callees, called);
            }
            None => leaves.push(leaf),
        }
    }
}

/// The files of the crate's integration tests, which the leaf stage reads.
pub(in crate::loader::database) fn leaf_files(graph: &CrateIr) -> CordialResult<Vec<PathBuf>> {
    use crate::IrView;
    Ok(graph
        .source_observability()?
        .files()
        .iter()
        .filter(|file| file.kind() == crate::ir::ObservabilityFileKind::Test)
        .map(|file| file.snapshot().path().clone())
        .collect())
}
