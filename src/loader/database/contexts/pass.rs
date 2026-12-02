//! Harvest each cfg context's facts into the IR.
//!
//! Each context is a copy of the workspace's crates under its cfg, added beside
//! the ordinary ones (see `context_crates`). Nothing is toggled: the ordinary
//! crates' inputs are never written, so what the database computed for them
//! stays valid, and a context's facts are read from its own crates and copied
//! into the IR.

use super::LocalCfgs;
use super::activity::Activity;
use super::file_results::{FileResults, FunctionReading};
use super::merge::{Pending, declares_a_name_twice, group};
use super::plan::{Covered, asked};
use crate::loader::database::{
    SourceDatabase,
    item_key,
    populate::expanded_definition,
    queries::evidence_of,
    types,
};
use crate::{
    CfgPlanning, CordialResult, CrateIr, NodeId, SemanticContextFunction, SemanticContextKey,
    SemanticContextPlan, SemanticItemId,
};
use ra_ap_hir::{Semantics, attach_db};
use ra_ap_syntax::{AstNode, TextRange, ast};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use tracing::instrument;

/// Where the pass over the cfg contexts has got to, in a form another process can take it up from:
/// what is analysed, what is queued, what is requested and what the planning has covered (by file
/// path, since a file's number is its process's own).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(in crate::loader::database) struct ContextsState {
    analysed: Vec<SemanticContextKey>,
    seen: Vec<SemanticContextKey>,
    queue: Vec<(SemanticContextKey, Vec<SemanticContextKey>)>,
    covered: Vec<(String, super::plan::Clause)>,
}

impl ContextsState {
    /// How many contexts are analysed.
    #[must_use]
    pub(in crate::loader::database) fn analysed(&self) -> usize {
        self.analysed.len()
    }
}

/// Contexts still to analyse, and every request ever made.
#[derive(Debug, Default)]
struct Wanted {
    seen: Vec<SemanticContextKey>,
    queue: VecDeque<Pending>,
}

impl Wanted {
    /// Queue contexts the caller named, each analysed exactly as written.
    #[instrument(level = "trace", skip(self, contexts))]
    fn add_exact(&mut self, contexts: Vec<SemanticContextKey>) {
        for context in contexts {
            if !context.is_ordinary() && !self.seen.contains(&context) {
                self.seen.push(context.clone());
                self.queue.push_back(Pending::single(context));
            }
        }
    }

    /// Queue the requests not seen before, combining the compatible ones.
    #[instrument(level = "trace", skip(self, contexts))]
    fn add(&mut self, contexts: Vec<SemanticContextKey>) {
        let mut fresh = Vec::new();
        for context in contexts {
            if !context.is_ordinary() && !self.seen.contains(&context) {
                self.seen.push(context.clone());
                fresh.push(context);
            }
        }
        for pending in group(fresh) {
            self.seen.push(pending.key().clone());
            self.queue.push_back(pending);
        }
    }
}

impl Wanted {
    /// The next context to analyse. When the crates are flipped, the one that is the fewest atoms away from
    /// `current`, the context the cfg is as of, so that the contexts share the most; otherwise the first.
    fn next_after(&mut self, current: Option<&SemanticContextKey>) -> Option<Pending> {
        let Some(current) = current else {
            return self.queue.pop_front();
        };
        let nearest = self
            .queue
            .iter()
            .enumerate()
            .min_by_key(|(_, pending)| current.atoms_apart(pending.key()))
            .map(|(index, _)| index)?;
        self.queue.remove(nearest)
    }
}

/// The graph node of every function item, by file and source range.
#[derive(Debug, Default)]
pub(in crate::loader::database) struct FunctionNodes {
    nodes: HashMap<(PathBuf, TextRange), NodeId>,
    by_file: HashMap<PathBuf, Vec<NodeId>>,
}

/// What a [`FunctionNodes`] is made of, in a form another process can read: ranges as their two ends.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(in crate::loader::database) struct FunctionNodesState {
    nodes: Vec<(PathBuf, u32, u32, NodeId)>,
    by_file: Vec<(PathBuf, Vec<NodeId>)>,
}

impl FunctionNodes {
    /// This, in the form a store keeps it in.
    #[instrument(level = "trace", skip(self))]
    pub(in crate::loader::database) fn to_state(&self) -> FunctionNodesState {
        FunctionNodesState {
            nodes: self
                .nodes
                .iter()
                .map(|((path, range), node)| {
                    (
                        path.clone(),
                        u32::from(range.start()),
                        u32::from(range.end()),
                        *node,
                    )
                })
                .collect(),
            by_file: self
                .by_file
                .iter()
                .map(|(path, nodes)| (path.clone(), nodes.clone()))
                .collect(),
        }
    }

    /// What a store kept, as it was.
    #[instrument(level = "trace", skip(state))]
    pub(in crate::loader::database) fn from_state(state: FunctionNodesState) -> Self {
        Self {
            nodes: state
                .nodes
                .into_iter()
                .map(|(path, start, end, node)| {
                    ((path, TextRange::new(start.into(), end.into())), node)
                })
                .collect(),
            by_file: state.by_file.into_iter().collect(),
        }
    }

    #[instrument(level = "trace", skip(self, path, range, node))]
    pub(in crate::loader::database) fn insert(
        &mut self,
        path: &Path,
        range: TextRange,
        node: NodeId,
    ) {
        if self
            .nodes
            .insert((path.to_path_buf(), range), node)
            .is_none()
        {
            self.by_file
                .entry(path.to_path_buf())
                .or_default()
                .push(node);
        }
    }

    #[instrument(level = "trace", skip(self, path, range))]
    pub(in crate::loader::database) fn get(&self, path: &Path, range: TextRange) -> Option<NodeId> {
        self.nodes.get(&(path.to_path_buf(), range)).copied()
    }
}

/// How many of the functions a context keeps that the ordinary build has too are named in the log, with the parts of
/// their facts that differ.
const KEPT_NAMED: usize = 25;

impl SourceDatabase {
    /// Analyse the cfg contexts the options name and, when planning is on, the
    /// ones the workspace's own gates ask for, recording their facts in `graph`.
    #[instrument(level = "debug", skip_all, err(level = "warn"))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(in crate::loader::database) fn project_contexts(
        &mut self,
        paths: &[PathBuf],
        nodes: &FunctionNodes,
        graph: &mut CrateIr,
        session: Option<&mut super::flip::FlipSession>,
    ) -> CordialResult<()> {
        // A flipped context is written into, settled over and planned from the crates the target reaches, and not
        // every crate of the workspace: what a target's facts depend on is its own crates and what they depend on.
        // The session is the caller's when the leaf pass goes on from it, and this pass's own when it does not.
        let mut own = None;
        let session = match session {
            Some(session) => session,
            None => own.insert(self.begin_session(paths)),
        };
        let mut analysed = Vec::new();
        // A process that takes up a run an earlier one began goes on from the contexts it analysed.
        let resume = self.resume_contexts.take();
        let outcome = self.analyse_contexts(session, paths, nodes, graph, &mut analysed, resume);
        if let Some(own) = own {
            self.finish_session(own);
        }
        // Gated code is extra evidence: failing to analyse it must not fail a run
        // that asked for nothing else. The plan says it is incomplete, and the log
        // carries the whole error chain.
        let complete = outcome.unwrap_or_else(|error| {
            tracing::warn!(
                target: "cordial::semantic::contexts",
                error = ?error,
                analysed = analysed.len(),
                "cfg context analysis failed; gated code beyond it reports no active context"
            );
            false
        });
        let plan = SemanticContextPlan::new(analysed, complete);
        graph.set_attr(
            graph.root(),
            crate::ATTR_SEMANTIC_CONTEXT_PLAN,
            serde_json::to_value(plan)?,
        )?;
        Ok(())
    }

    /// Analyse queued contexts, recording each in `analysed` as it starts so the
    /// plan is accurate even when an error ends the pass. Returns whether planning
    /// reached its fixed point.
    #[instrument(level = "debug", skip_all, err(level = "warn"))]
    #[hotpath::measure]
    fn analyse_contexts(
        &mut self,
        session: &mut super::flip::FlipSession,
        paths: &[PathBuf],
        nodes: &FunctionNodes,
        graph: &mut CrateIr,
        analysed: &mut Vec<SemanticContextKey>,
        resume: Option<ContextsState>,
    ) -> CordialResult<bool> {
        let super::flip::FlipSession { cfgs, run } = session;
        let cfgs: &LocalCfgs = cfgs;
        let options = self.cargo_options.clone().unwrap_or_default();
        let automatic = *options.cfg_planning() == CfgPlanning::Automatic;
        let ordinary = SemanticContextKey::ordinary();
        let mut covered = Covered::default();
        let mut wanted = Wanted::default();
        if let Some(state) = resume {
            // The planning was done by the process that began this: what it asked for and had
            // covered is what this one goes on from.
            tracing::info!(
                target: "cordial::semantic::contexts",
                analysed = state.analysed.len(),
                queued = state.queue.len(),
                "the cfg contexts are taken up from an earlier process"
            );
            analysed.extend(state.analysed);
            wanted.seen = state.seen;
            wanted.queue = state
                .queue
                .into_iter()
                .map(|(key, members)| Pending::restored(key, members))
                .collect();
            covered =
                Covered::from_paths(state.covered, &|path| self.file_id(Path::new(path)).ok());
        } else {
            self.reporter.say("Planning cfg contexts");
            wanted.add_exact(options.cfg_contexts().clone());
        }
        if automatic && !self.has_resumed_contexts(analysed, &wanted) {
            let _plan = crate::Segment::begin("plan");
            let _watch = crate::process_memory::Watch::start("planning scan".to_owned());
            let planned_over: std::collections::BTreeSet<_> = cfgs.cfgs().map(|(krate, _)| *krate).collect();
            wanted.add(asked(
                &self.db,
                &ordinary,
                &mut covered,
                None,
                &planned_over,
                &HashMap::new(),
            ));
            crate::process_memory::log("planning scan done");
        }
        // Read before any context is entered, while the crates have the ordinary cfg.
        let unresolved = self.files_with_unresolved_attributes(paths);
        let mut failure = None;
        // The context the cfg is as of: a flip is written over it, so the nearest one is taken next.
        let mut current = ordinary.clone();
        // The gates of the files, read once while the crates have the ordinary cfg: they are a function of the text alone.
        let gate_index = super::relevance::GateIndex::of(&self.db, &cfgs.cfgs().map(|(krate, _)| *krate).collect());
        let mut activity = Activity::default();
        let mut results = FileResults::default();
        // The observability inventory the contexts are merged into, held for the pass and written once: it was read from the graph and written back for each.
        let mut inventory: Option<crate::ir::SourceObservability> = None;
        while let Some(pending) = wanted.next_after(Some(&current)) {
            current = pending.key().clone();
            let context = pending.key().clone();
            let _context_segment = crate::Segment::begin("context");
            // What this context cost, as the counts the run keeps: so that a record says which contexts cost what and why, and not only the sum.
            let executed_before = crate::LiveStatus::global().executed();
            let verified_before = salsa::deep_verifications();
            let stale_before: u64 = salsa::stale_by_cause().values().sum();
            let (read_before, given_before) = (results.read, results.reused);
            let (observed_before, observed_given_before) = (results.observed_new, results.observed_given);
            self.reporter.say(format!(
                "Analysing cfg context {} ({} queued): {context}",
                analysed.len() + 1,
                wanted.queue.len()
            ));
            let watch =
                crate::process_memory::Watch::start(format!("cfg context {}", analysed.len() + 1));
            let stage = std::time::Instant::now();
            // What the context can change what is read of, from the gates of the files: asked in the ordinary state, before the context's
            // cfg is written, since the gates are a function of the text alone and what is first made while a cfg is flipped is not
            // what a saved state keeps.
            let relevance = {
                let _relevance = crate::Segment::begin("relevance");
                super::relevance::Relevance::of(&gate_index, &context)
            };
            let enter = crate::Segment::begin("enter");
            let added = self.flip_context(cfgs, &context);
            let entered = stage.elapsed();
            drop(enter);
            crate::process_memory::log("cfg context entered");
            if pending.is_merged() && declares_a_name_twice(&self.db, &added.crate_set()) {
                tracing::debug!(
                    target: "cordial::semantic::contexts",
                    %context,
                    members = pending.members().len(),
                    "merged cfg context declares a name twice; splitting it"
                );
                for half in pending.halves().into_iter().rev() {
                    wanted.queue.push_front(half);
                }
                self.finish_context("split cfg context");
                continue;
            }
            let index = u32::try_from(analysed.len()).unwrap_or(u32::MAX);
            analysed.push(context.clone());
            let files = Files {
                paths,
                nodes,
                context: &added,
                unresolved: &unresolved,
                relevance: &relevance,
                gates: &gate_index,
            };
            let stage = std::time::Instant::now();
            let harvest = crate::Segment::begin("harvest");
            let outcome = self.harvest(&context, index, &files, graph, &mut activity, &mut results);
            let harvested = stage.elapsed();
            drop(harvest);
            if let Some(modules) = run.as_ref().and_then(|run| run.modules()) {
                self.audit_flip(modules, &context);
            }
            crate::process_memory::log("cfg context harvested");
            let outcome = outcome.and_then(|()| {
                let stage = std::time::Instant::now();
                #[cfg(feature = "tracing")]
                {
                    let _observability = crate::Segment::begin("observability");
                    if inventory.is_none() {
                        inventory = Some(crate::IrView::source_observability(graph)?);
                    }
                    if let Some(inventory) = inventory.as_mut() {
                        // What a file said in an earlier context that changes the same of what reaches it is in the inventory already.
                        self.merge_context_observability(inventory, &added, &mut |path, file| {
                            if unresolved.contains(path) {
                                return false;
                            }
                            if !relevance.reaches(file) {
                                return true;
                            }
                            match gate_index.what_the_file_depends_on(file, &context) {
                                Some(reaching) => results.merged_observability(path, reaching),
                                None => false,
                            }
                        })?;
                    }
                }
                let merged = stage.elapsed();
                let stage = std::time::Instant::now();
                let _plan_more = crate::Segment::begin("plan_more");
                if automatic {
                    wanted.add(asked(
                        &self.db,
                        &context,
                        &mut covered,
                        None,
                        &added.crate_set(),
                        &added.originals(),
                    ));
                }
                Ok((merged, stage.elapsed()))
            });
            // Observability and gate discovery still read this context after harvesting.
            // Ask for eviction only once those consumers have finished.
            let stage = std::time::Instant::now();
            let end = crate::Segment::begin("end");
            self.end_context("cfg context", &context, cfgs, run.as_mut());
            if crate::memory_limit::pressured() {
                graph.drop_decoded_attrs();
            }
            let finished = stage.elapsed();
            drop(end);
            drop(watch);
            let (merged, planned) = match outcome {
                Ok(done) => done,
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            };
            // What a process that takes up the run needs to go on from here is kept, and the process
            // ends here if it is the kind that does.
            let kept = crate::Segment::begin("kept");
            let state = self.contexts_state(analysed, &wanted, &covered);
            if crate::result_store::active() {
                activity.write(graph)?;
                if let Some(inventory) = inventory.as_ref() {
                    graph.set_attr(graph.root(), crate::ir::ATTR_SOURCE_OBSERVABILITY, serde_json::to_value(inventory)?)?;
                }
            }
            self.stage_done(graph, Some(&state), &format!("context-{}", analysed.len()));
            drop(kept);
            let verified_now = salsa::deep_verifications();
            let name = {
                let text = context.to_string();
                format!("{:03} {}", analysed.len(), text.chars().take(70).collect::<String>())
            };
            crate::run_metrics::record_context(crate::run_metrics::ContextRow {
                index: analysed.len() as u64,
                context: context.to_string(),
                reached_files: relevance.held_files() as u64,
                files_read_always: relevance.files_read_always(),
                files: relevance.files(),
                everything: relevance.reads_everything(),
                files_read: results.read - read_before,
                files_given: results.reused - given_before,
                readings_kept: results.kept_readings(),
                observability_read: results.observed_new - observed_before,
                observability_given: results.observed_given - observed_given_before,
                executed: crate::LiveStatus::global().executed().saturating_sub(executed_before),
                stale_memos: salsa::stale_by_cause().values().sum::<u64>().saturating_sub(stale_before),
                verified_memos: verified_now.0.saturating_sub(verified_before.0),
                verified_edges: verified_now.1.saturating_sub(verified_before.1),
                entered_ms: entered.as_millis() as u64,
                harvested_ms: harvested.as_millis() as u64,
                observability_ms: merged.as_millis() as u64,
                finished_ms: finished.as_millis() as u64,
            });
            tracing::info!(
                target: "cordial::context_cost",
                what = %name,
                entered_ms = entered.as_millis() as u64,
                harvested_ms = harvested.as_millis() as u64,
                observability_ms = merged.as_millis() as u64,
                finished_ms = finished.as_millis() as u64,
                executed = crate::LiveStatus::global().executed().saturating_sub(executed_before),
                stale_memos = salsa::stale_by_cause().values().sum::<u64>().saturating_sub(stale_before),
                verified_memos = verified_now.0.saturating_sub(verified_before.0),
                verified_edges = verified_now.1.saturating_sub(verified_before.1),
                held_files = relevance.held_files() as u64,
                everything = u64::from(relevance.reads_everything()),
                "what one cfg context cost"
            );
            tracing::info!(
                target: "cordial::semantic::contexts",
                %context,
                analysed = analysed.len(),
                queued = wanted.queue.len(),
                entered_ms = entered.as_millis() as u64,
                harvested_ms = harvested.as_millis() as u64,
                finished_ms = finished.as_millis() as u64,
                observability_ms = merged.as_millis() as u64,
                planned_ms = planned.as_millis() as u64,
                "cfg context analysed"
            );
            crate::process_memory::log("cfg context analysed");
        }
        activity.write(graph)?;
        if let Some(inventory) = inventory.take() {
            graph.set_attr(graph.root(), crate::ir::ATTR_SOURCE_OBSERVABILITY, serde_json::to_value(inventory)?)?;
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(wanted.queue.is_empty())
    }

    /// Whether the planning scan was done already, by a process this one takes the run up from.
    fn has_resumed_contexts(&self, analysed: &[SemanticContextKey], wanted: &Wanted) -> bool {
        !analysed.is_empty() || !wanted.queue.is_empty() || !wanted.seen.is_empty()
    }

    /// Where the pass has got to, as another process can take it up from.
    #[instrument(level = "trace", skip_all)]
    fn contexts_state(
        &self,
        analysed: &[SemanticContextKey],
        wanted: &Wanted,
        covered: &Covered,
    ) -> ContextsState {
        ContextsState {
            analysed: analysed.to_vec(),
            seen: wanted.seen.clone(),
            queue: wanted
                .queue
                .iter()
                .map(|pending| (pending.key().clone(), pending.members().clone()))
                .collect(),
            covered: covered.by_path(&|file| Some(self.vfs.file_path(file).to_string())),
        }
    }

    /// Say which crates a file is in, and which of them the context flipped: a file that several crates splice in is
    /// read through the first of them, and a definition found through one the context did not flip is the ordinary
    /// build's.
    #[instrument(level = "trace", skip(self, context))]
    fn say_the_crates_of_a_file(&self, path: &std::path::Path, file: ra_ap_ide_db::base_db::FileId, context: &crate::ContextCrates) {
        let crates = ra_ap_ide_db::base_db::relevant_crates(&self.db, file);
        let flipped = context.crate_set();
        let name = |krate: &ra_ap_ide_db::base_db::Crate| {
            ra_ap_hir::Crate::from(*krate).display_name(&self.db).map_or_else(|| "?".to_owned(), |name| name.to_string())
        };
        tracing::debug!(
            target: "cordial::semantic::harvest",
            file = %path.display(),
            crates = crates.len() as u64,
            crates_flipped = crates.iter().filter(|krate| flipped.contains(*krate)).count() as u64,
            first = %crates.first().map_or_else(String::new, name),
            first_flipped = crates.first().is_some_and(|krate| flipped.contains(krate)),
            "the crates a file is in, and how many of them the context flipped"
        );
    }

    /// Say how the definition of a function of a flipped context was found (what is written, or what an attribute
    /// macro made of it), how it was made, and whether its crate is one the context flipped.
    #[instrument(level = "trace", skip(self, function, definition, context))]
    fn say_how_a_function_was_found(
        &self,
        function: &ast::Fn,
        definition: ra_ap_hir::Function,
        via_to_def: bool,
        context: &crate::ContextCrates,
    ) {
        let krate = definition.module(&self.db).krate(&self.db);
        let identity = types::identity(&self.db, definition.into());
        tracing::debug!(
            target: "cordial::semantic::harvest",
            function = %ast::HasName::name(function).map_or_else(String::new, |name| name.text().to_string()),
            found_by = if via_to_def { "what is written" } else { "the attribute macro's expansion" },
            made = ?item_key::made_how(&self.db, identity),
            krate = %krate.display_name(&self.db).map_or_else(|| "?".to_owned(), |name| name.to_string()),
            krate_flipped = context.crate_set().contains(&krate.base()),
            "a function of the context is found"
        );
    }

    /// The files, of those given, whose attributes the ordinary build could not resolve for want of a scope.
    #[instrument(level = "debug", skip_all)]
    fn files_with_unresolved_attributes(&self, paths: &[PathBuf]) -> BTreeSet<PathBuf> {
        let unresolved: BTreeSet<PathBuf> = paths
            .iter()
            .filter(|path| {
                let Ok(file) = self.file_id(path) else {
                    return false;
                };
                let key = super::super::queries::FileKey::new(&self.db, file, path.to_path_buf());
                super::super::queries::file_facts(&self.db, key)
                    .as_ref()
                    .is_some_and(|facts| facts.attributes().has_unresolved())
            })
            .cloned()
            .collect();
        tracing::info!(
            target: "cordial::semantic::instrument",
            files = paths.len() as u64,
            unresolved = unresolved.len() as u64,
            "the files whose attributes the ordinary build could not resolve"
        );
        unresolved
    }

    /// Record, on the node of each item of `path`, its attributes as this context reads them: the context is where
    /// the file has a scope, so what the ordinary build could not say of an attribute path is said here.
    #[instrument(level = "debug", skip(self, nodes, graph, context), err(level = "warn"))]
    fn record_context_attributes(
        &self,
        path: &Path,
        file: ra_ap_vfs::FileId,
        context: &SemanticContextKey,
        nodes: &FunctionNodes,
        graph: &mut CrateIr,
    ) -> CordialResult<()> {
        let key = super::super::queries::FileKey::new(&self.db, file, path.to_path_buf());
        let Some(facts) = super::super::queries::file_facts(&self.db, key).as_ref() else {
            return Ok(());
        };
        let (mut items, mut resolved) = (0u64, 0u64);
        for item in facts.attributes().items() {
            let range = TextRange::new(
                (item.range().start() as u32).into(),
                (item.range().end() as u32).into(),
            );
            let Some(node) = nodes.get(path, range) else {
                continue;
            };
            items += 1;
            resolved += item.attributes().iter().filter(|attribute| !attribute.instrument_unresolved()).count() as u64;
            push_attributes(graph, node, crate::SourceContextAttributes::new(context.clone(), item.clone()))?;
        }
        tracing::info!(
            target: "cordial::semantic::instrument",
            %context,
            file = %path.display(),
            items,
            resolved,
            "the attributes of a file's items as a context reads them"
        );
        Ok(())
    }

    /// Copy the active context's facts into `graph`.
    ///
    /// Every function that resolves records that it is active in this context.
    /// Full facts and call edges are kept only where this context's cfg change
    /// can matter: a function inactive in the ordinary build, one inside or
    /// holding a gate the context flips, or one that mentions a name such a gate
    /// defines.
    #[instrument(level = "debug", skip_all, fields(context = %context), err(level = "warn"))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    fn harvest(
        &self,
        context: &SemanticContextKey,
        index: u32,
        files: &Files<'_>,
        graph: &mut CrateIr,
        activity: &mut Activity,
        results: &mut FileResults,
    ) -> CordialResult<()> {
        self.say_the_crates(&format!("flipped {context}"), Some(&files.context.crate_set()));
        attach_db(&self.db, || {
            let sema = Semantics::new(&self.db);
            let roots = self
                .projection_context()?
                .packages()
                .iter()
                .map(|package| package.root().clone())
                .collect();
            let locator = super::super::external::Locator::new(&self.db, roots);
            let mut definitions: HashMap<SemanticItemId, NodeId> = HashMap::new();
            // Each call as the facts give its target.
            let mut calls: Vec<(NodeId, SemanticItemId)> = Vec::new();
            // The functions the context's copy has, and those of them it kept full facts for
            // (the rest are only marked active): the share a context changes.
            let (mut functions, mut kept, mut new_here) = (0usize, 0usize, 0usize);
            // What the context can change what is read of, so that a file it cannot is not read at all: of the files, and the functions
            // in them that the ordinary build has too.
            let relevance = files.relevance;
            let (mut skipped_files, mut skipped_functions) = (0usize, 0usize);
            // Of the functions the context kept that the ordinary build has too: how many differ in each part of
            // their facts, and the first few named, so that the log says what a kept function changed.
            let mut differing: BTreeMap<crate::FactPart, usize> = BTreeMap::new();
            let mut named = 0usize;
            // The same, by the set of parts that differ together; and for a function whose identity changed, how
            // the ordinary build's definition was made and how this context's was.
            let mut differing_together: BTreeMap<String, usize> = BTreeMap::new();
            let mut identity_changes: BTreeMap<String, usize> = BTreeMap::new();
            // How many functions each file has in this context, said once the file is done, so that two runs of a
            // crate can be told apart by file when their totals are not the same.
            let mut file_started: Option<(&std::path::Path, usize)> = None;
            // Where the time of the files went, by what was done: the loop below does them for every function in turn.
            let mut time = HarvestTime::default();
            let say_file = |started: Option<(&std::path::Path, usize)>, functions: usize| {
                if let Some((path, at)) = started {
                    tracing::debug!(
                        target: "cordial::semantic::files",
                        %context,
                        file = %path.display(),
                        functions = functions - at,
                        "the functions a file has in this context"
                    );
                }
            };
            for path in files.paths {
                say_file(file_started, functions);
                file_started = Some((path.as_ref(), functions));
                // The context reads the files of the ordinary crates: the file is the ordinary build's.
                let file = self.file_id(path)?;
                if !files.unresolved.contains(path) && !relevance.reaches(file) {
                    // Nothing in it can differ: what is active in it is what the ordinary build has active, and no memo of a function
                    // of it is read.
                    skipped_files += 1;
                    if !activity.knows(path) {
                        let tree = time.of(Reading::Parse, || sema.parse(sema.attach_first_edition(file)));
                        let mut ordinary = Vec::new();
                        for function in tree.syntax().descendants().filter_map(ast::Fn::cast) {
                            let Some(node) = files.nodes.get(path, function.syntax().text_range()) else {
                                continue;
                            };
                            if let Some(facts) = crate::IrView::semantic_function(graph, node)? {
                                ordinary.push((node, *facts.definition()));
                            }
                        }
                        activity.keep(path, ordinary);
                    }
                    // A call into the file from a function of a file the context reads is to a function the ordinary build has, whose definition the file gives and the context does not read.
                    definitions.extend(activity.definitions_in(path));
                    let said = activity.push_file(path, index);
                    functions += said;
                    skipped_functions += said;
                    continue;
                }
                self.say_the_crates_of_a_file(path, file, files.context);
                if files.unresolved.contains(path) {
                    self.record_context_attributes(path, file, context, files.nodes, graph)?;
                }
                // The contexts that change the same of what reaches the file read it the same: the reading is kept, and the others are given it.
                let reaching = (!files.unresolved.contains(path)).then(|| files.gates.what_the_file_depends_on(file, context)).flatten();
                if let Some(reading) = reaching.as_ref().and_then(|reaching| results.get(path, reaching)) {
                    results.reused += 1;
                    for function in reading.iter() {
                        activity.push(function.node, index);
                        functions += 1;
                        definitions.insert(function.id, function.node);
                        if function.new {
                            new_here += 1;
                            locator.record_trait_implementation(graph, function.id, function.node)?;
                        }
                        if let Some((facts, called)) = &function.kept {
                            kept += 1;
                            calls.extend(called.iter().map(|target| (function.node, *target)));
                            activity.push_facts(function.node, SemanticContextFunction::new(context.clone(), facts.clone()));
                        }
                    }
                    continue;
                }
                results.read += 1;
                let mut reading: Vec<FunctionReading> = Vec::new();
                let tree = time.of(Reading::Parse, || sema.parse(sema.attach_first_edition(file)));
                for function in tree.syntax().descendants().filter_map(ast::Fn::cast) {
                    let range = function.syntax().text_range();
                    let Some(node) = files.nodes.get(path, range) else {
                        continue;
                    };
                    let (definition, via_to_def) = match time.of(Reading::ToDef, || sema.to_def(&function)) {
                        Some(definition) => (definition, true),
                        None => match time.of(Reading::ToDef, || expanded_definition(&sema, &function)) {
                            Some(definition) => (definition, false),
                            None => continue,
                        },
                    };
                    self.say_how_a_function_was_found(&function, definition, via_to_def, files.context);
                    definitions.insert(
                        types::identity(&self.db, definition.into()),
                        node,
                    );
                    activity.push(node, index);
                    functions += 1;
                    let ordinary = time.of(Reading::Compare, || crate::IrView::semantic_function(graph, node))?;
                    let new = ordinary.is_none();
                    let id = types::identity(&self.db, definition.into());
                    if new {
                        new_here += 1;
                        time.of(Reading::Graph, || {
                            locator.record_trait_implementation(
                                graph,
                                types::identity(&self.db, definition.into()),
                                node,
                            )
                        })?;
                    }
                    let facts = time.of(Reading::Evidence, || evidence_of(&self.db, definition).as_ref());
                    // The crates are the ordinary ones, so what is asked of them is the ordinary build's
                    // own answer when the cfg changed nothing it read: the facts are kept when they are
                    // not the ordinary ones.
                    let Some(facts) = facts else {
                        if new {
                            return Err(crate::CordialError::workspace_source_facts_missing(
                                "semantic function source",
                            ));
                        }
                        reading.push(FunctionReading { node, id, new, kept: None });
                        continue;
                    };
                    let compared = std::time::Instant::now();
                    let here = super::super::queries::in_file(&self.db, definition, facts);
                    let same = ordinary.as_ref() == Some(&here);
                    time.compare += compared.elapsed();
                    if same {
                        reading.push(FunctionReading { node, id, new, kept: None });
                        continue;
                    }
                    if let Some(ordinary) = ordinary.as_ref() {
                        let parts = ordinary.parts_that_differ(&here);
                        for part in &parts {
                            *differing.entry(*part).or_default() += 1;
                        }
                        *differing_together.entry(format!("{parts:?}")).or_default() += 1;
                        if parts.contains(&crate::FactPart::Definition) {
                            let change = format!(
                                "{:?} -> {:?}",
                                item_key::made_how(&self.db, *ordinary.definition()),
                                item_key::made_how(&self.db, *here.definition())
                            );
                            *identity_changes.entry(change).or_default() += 1;
                        }
                        if named < KEPT_NAMED {
                            named += 1;
                            tracing::info!(
                                target: "cordial::semantic::kept",
                                %context,
                                function = here.label(),
                                parts = ?parts,
                                detail = parts
                                    .iter()
                                    .map(|part| format!("{part:?}: {}", ordinary.difference_in(&here, *part)))
                                    .collect::<Vec<_>>()
                                    .join(" | "),
                                ordinary_definition = item_key::description_of(&self.db, *ordinary.definition()),
                                context_definition = item_key::description_of(&self.db, *here.definition()),
                                "a function the ordinary build has, whose facts this context changes"
                            );
                        }
                    }

                    kept += 1;
                    let facts = super::super::queries::in_file(&self.db, definition, facts);
                    let mut called = Vec::new();
                    for call in facts.calls() {
                        if let crate::SemanticCallTarget::Function(target) = call.target() {
                            calls.push((node, *target));
                            called.push(*target);
                        }
                    }
                    reading.push(FunctionReading { node, id, new, kept: Some((facts.clone(), called)) });
                    activity.push_facts(node, SemanticContextFunction::new(context.clone(), facts));
                }
                if let Some(reaching) = reaching {
                    results.keep(path, reaching, reading);
                }
            }
            say_file(file_started, functions);
            self.files_reached_by_the_flips.fetch_add(results.read + results.reused, std::sync::atomic::Ordering::Relaxed);
            let calling = std::time::Instant::now();
            tracing::info!(
                target: "cordial::semantic::contexts",
                %context,
                functions,
                new_here,
                kept,
                skipped_files,
                skipped_functions,
                files_read = results.read,
                files_reused = results.reused,
                differing = ?differing,
                differing_together = ?differing_together,
                identity_changes = ?identity_changes,
                parse_micros = micros(time.parse),
                to_def_micros = micros(time.to_def),
                evidence_micros = micros(time.evidence),
                compare_micros = micros(time.compare),
                graph_micros = micros(time.graph),
                "the files of a flipped context"
            );
            let mut edges: BTreeSet<(NodeId, NodeId)> = BTreeSet::new();
            let mut external: BTreeMap<NodeId, BTreeSet<crate::FunctionLocation>> = BTreeMap::new();
            for (caller, target) in calls {
                let callee = definitions.get(&target);
                tracing::debug!(
                    target: "cordial::semantic::contexts",
                    ?caller,
                    ?target,
                    %context,
                    resolved = callee.is_some(),
                    "context call edge"
                );
                if let Some(callee) = callee {
                    edges.insert((caller, *callee));
                } else if let Some(location) = locator.locate(target) {
                    external.entry(caller).or_default().insert(location);
                }
            }
            for (caller, callee) in edges {
                graph.insert_context_call(caller, callee, context.clone())?;
            }
            for (caller, locations) in external {
                push_external_calls(graph, caller, locations, context)?;
            }
            tracing::info!(
                target: "cordial::semantic::contexts",
                %context,
                calls_micros = micros(calling.elapsed()),
                "the calls a flipped context's functions make were resolved and written"
            );
            Ok(())
        })
    }
}

/// Where the time of reading the files of a context went, by what was done.
#[derive(Default)]
struct HarvestTime {
    /// Parsing the files.
    parse: std::time::Duration,
    /// Finding the definition each function is.
    to_def: std::time::Duration,
    /// Asking for the evidence of each function.
    evidence: std::time::Duration,
    /// Comparing what a function says here with what the ordinary build said.
    compare: std::time::Duration,
    /// Writing the graph.
    graph: std::time::Duration,
}

/// What the files of a context are being read for.
#[derive(Clone, Copy)]
enum Reading {
    Parse,
    ToDef,
    Evidence,
    Compare,
    Graph,
}

impl HarvestTime {
    /// Run `work`, adding what it took to the part it was for.
    fn of<T>(&mut self, part: Reading, work: impl FnOnce() -> T) -> T {
        let started = std::time::Instant::now();
        let done = work();
        let spent = started.elapsed();
        match part {
            Reading::Parse => self.parse += spent,
            Reading::ToDef => self.to_def += spent,
            Reading::Evidence => self.evidence += spent,
            Reading::Compare => self.compare += spent,
            Reading::Graph => self.graph += spent,
        }
        done
    }
}

/// Microseconds, as an event field.
fn micros(time: std::time::Duration) -> u64 {
    u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
}

/// The files of one projection, the graph node of each function in them, and the
/// context's copy of the workspace they are read through.
struct Files<'a> {
    paths: &'a [PathBuf],
    nodes: &'a FunctionNodes,
    context: &'a crate::ContextCrates,
    /// The files whose attributes the ordinary build could not resolve, which a context that has a scope for them
    /// is asked to.
    unresolved: &'a BTreeSet<PathBuf>,
    /// What the context can change what is read of, by file.
    relevance: &'a super::relevance::Relevance,
    /// What of a context reaches each file.
    gates: &'a super::relevance::GateIndex,
}

/// Add the calls `node` makes into other crates in this context to those already
/// recorded on it.
#[instrument(
    level = "trace",
    skip(graph, locations, node, context),
    err(level = "warn")
)]
fn push_external_calls(
    graph: &mut CrateIr,
    node: NodeId,
    locations: BTreeSet<crate::FunctionLocation>,
    context: &SemanticContextKey,
) -> CordialResult<()> {
    let mut calls = crate::IrView::external_calls(graph, node)?;
    calls.extend(
        locations
            .into_iter()
            .map(|location| crate::ExternalCall::new(location, Some(context.clone()))),
    );
    graph.set_attr(
        node,
        crate::ATTR_EXTERNAL_CALLS,
        serde_json::to_value(calls)?,
    )
}

/// Add one context's reading of the attributes of the item on `node` to those already recorded on it.
#[instrument(level = "trace", skip(graph, entry, node), err(level = "warn"))]
fn push_attributes(
    graph: &mut CrateIr,
    node: NodeId,
    entry: crate::SourceContextAttributes,
) -> CordialResult<()> {
    let mut entries = crate::IrView::source_context_attributes(graph, node)?;
    entries.push(entry);
    graph.set_attr(
        node,
        crate::ATTR_SOURCE_CONTEXT_ATTRIBUTES,
        serde_json::to_value(entries)?,
    )
}

