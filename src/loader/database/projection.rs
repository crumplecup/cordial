//! Project canonical database source and semantic facts into shared IR.

#[cfg(feature = "antipatterns")]
mod antipatterns;
#[cfg(feature = "cli_layout")]
mod cli_layout;
mod declarations;
mod stages;
#[cfg(any(
    feature = "allows",
    feature = "cfg_hygiene",
    feature = "cfg_scatter",
    feature = "glob_imports",
    feature = "inline_tests",
    feature = "modularity",
    feature = "pageantry",
    feature = "derives",
    feature = "visibility",
    feature = "cli_layout"
))]
use super::scan_queries;
pub(super) use declarations::source_of;
#[cfg(feature = "internal_error_chain")]
mod error_apply;
#[cfg(feature = "internal_error_chain")]
mod error_architecture;
#[cfg(feature = "error_chain")]
mod error_chains;
#[cfg(feature = "internal_error_chain")]
mod error_compliance;
#[cfg(feature = "internal_error_chain")]
mod error_signatures;
#[cfg(feature = "error_sites")]
mod error_sites;
#[cfg(feature = "internal_error_chain")]
mod error_types;
#[cfg(feature = "tracing")]
mod observability;
#[cfg(feature = "panics")]
mod panics;
#[cfg(feature = "derives")]
mod path_inclusion;
mod selection;
#[cfg(feature = "verus_ir")]
mod verus;
#[cfg(feature = "visibility")]
mod visibility;

use super::SourceDatabase;
use crate::{CordialResult, CrateIr};
use ra_ap_hir::attach_db;
use std::path::PathBuf;
use tracing::instrument;

impl SourceDatabase {
    /// Materialize tracked semantic facts into the ordinary shared graph.
    /// Source paths belong to the target's loaded Cargo configuration. Use
    /// `project_target` to collect package scan roots and declared entry files.
    #[instrument(level = "debug", skip(self, paths, target), err(level = "warn"))]
    #[hotpath::measure]
    pub fn project(
        &mut self,
        target: &crate::CrateTarget,
        paths: &[PathBuf],
    ) -> CordialResult<CrateIr> {
        self.project_selection(target, paths, paths)
    }

    #[instrument(level = "debug", skip_all, err(level = "warn"))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    fn project_selection(
        &mut self,
        target: &crate::CrateTarget,
        paths: &[PathBuf],
        policy_paths: &[PathBuf],
    ) -> CordialResult<CrateIr> {
        // What is analysed, said in every segment of the projection; and the projection itself as the outermost one.
        let _scope = crate::Segment::scope(target.crate_name());
        let _projection = crate::Segment::begin("projection");
        crate::process_memory::log("projection begun");
        let context = self.projection_context()?;
        selection::validate_target(target, &context)?;
        super::queries::forget_computed();
        self.declare_cutoffs();
        // A run that keeps its results in a store opens the one of its inputs, which has what a run
        // before it with the same inputs did.
        self.open_results_store()?;
        crate::process_memory::log("results store opened");
        if self.unit_is_done("complete") {
            // The whole projection was done by a run with these inputs: its graph is what this run
            // is after.
            if let Some((graph, _)) = self.take_up_stage()? {
                tracing::info!(
                    target: "cordial::results",
                    "the projection of a run with these inputs is in the store: nothing is analysed again"
                );
                return Ok(graph);
            }
        }
        if self.restored {
            let _warm = crate::Segment::begin("warm");
            self.warm_persisted_dependencies(paths);
            self.warm_fingerprint();
        }
        // A process that takes up a run an earlier one began finds, in the run's store, the graph and
        // the outline the ordinary part made, and goes on from there.
        let taken_up = self.take_up_stage()?;
        let (mut graph, outline) = if let Some(stages) = taken_up {
            stages
        } else {
            #[cfg(feature = "cfg_hygiene")]
            let declarations = {
                let workspace_root = self
                    .workspace_root
                    .clone()
                    .unwrap_or_else(|| target.crate_root().clone());
                let mut inventory = crate::ir::SourcePolicyInventory::default();
                inventory.collect_declarations(target.crate_root(), &workspace_root, |path| {
                    self.input_text(path)
                })?;
                inventory
            };
            crate::process_memory::log("declarations collected");
            // A process that did the work of the evidence may end once it is in the store.
            let evidence = crate::Segment::begin("evidence");
            if self.prime_function_evidence() {
                self.evidence_done();
            }
            self.audit_reused_evidence()?;
            self.evict_regenerable("evidence");
            drop(evidence);
            crate::process_memory::log("function evidence primed");
            super::footprint::log(&mut self.db, "function evidence primed");
            #[cfg(any(
                feature = "error_sites",
                feature = "error_chain",
                feature = "internal_error_chain",
                feature = "tracing",
                feature = "verus_ir",
                feature = "visibility",
                feature = "allows",
                feature = "cfg_hygiene",
                feature = "cfg_scatter",
                feature = "glob_imports",
                feature = "inline_tests",
                feature = "modularity",
                feature = "pageantry",
                feature = "derives",
                feature = "cli_layout"
            ))]
            self.prime_file_scans(target)?;
            crate::process_memory::log("file scans primed");
            let ordinary_watch =
                crate::process_memory::Watch::start("ordinary projection".to_owned());
            let ordinary_segment = crate::Segment::begin("ordinary");
            let (mut graph, outline) = attach_db(&self.db, || {
                self.project_attached(
                    target,
                    paths,
                    policy_paths,
                    #[cfg(feature = "cfg_hygiene")]
                    declarations,
                )
            })?;
            drop(ordinary_watch);
            drop(ordinary_segment);
            crate::process_memory::log("ordinary projection done");
            let ordinary_after = crate::Segment::begin("ordinary_after");
            self.evict_regenerable("ordinary projection");
            if crate::memory_limit::pressured() {
                // What the steps read of the graph's bulk attributes goes back to bytes.
                let dropped = graph.drop_decoded_attrs();
                tracing::info!(
                    target: "cordial::eviction",
                    step = "ordinary projection",
                    dropped_decoded = dropped,
                    "the graph's bulk attributes that were read are bytes again"
                );
            }
            self.log_tables();
            // What the next process of a run in processes needs from the ordinary part is kept, and the
            // process ends here if it is the kind that does.
            self.store_outline(&outline);
            self.stage_done(&graph, None, "ordinary");
            drop(ordinary_after);
            (graph, outline)
        };
        // The state is saved from the ordinary build, before the cfg contexts flip it (see the handoff doc: what the flips make
        // is not in a saved state in any case). A run that fails in the contexts still leaves what it computed.
        //
        // What the ordinary build can say of itself before they flip it is asked first, so that it is in the saved state
        // and is not computed again by every run: which impls, traits, enums and blocks the map declares, and the inventories
        // of the files, which the flips do not change (they are not out of date after them, and a run that restored them
        // does not execute them).
        tracing::info!(target: "cordial::cache", "step: the declared roots are asked, before the save");
        self.prime_declared_roots();
        #[cfg(feature = "tracing")]
        if !self.unit_is_done("tracing-inventories") {
            tracing::info!(target: "cordial::cache", "step: the tracing inventories are made, before the save");
            let _inventories = crate::Segment::begin("inventories_before_the_save");
            self.prime_tracing_inventories(&outline);
        }
        tracing::info!(target: "cordial::cache", "step: the state is saved");
        let save = crate::Segment::begin("save");
        self.save_state();
        drop(save);
        // Gated code is analysed by changing the database's cfg input, which
        // needs the exclusive borrow the ordinary pass does not have.
        self.project_after_ordinary(paths, &outline, &mut graph)?;
        self.save_state_after_the_flips();
        // The whole projection is done: a run with the same inputs has the graph from the store.
        self.stage_complete(&graph);
        // What the database now holds, for a profile; it needs the database
        // exclusively, which it has here.
        #[cfg(feature = "hotpath")]
        crate::storage::record_database(&mut self.db);
        Ok(graph)
    }

    /// What follows the ordinary pass: the cfg contexts, then (with tracing) the inventories,
    /// the leaf functions and the observability calls, which read what the contexts found.
    #[instrument(level = "debug", skip_all, err(level = "warn"))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    fn project_after_ordinary(
        &mut self,
        paths: &[PathBuf],
        outline: &declarations::Outline,
        graph: &mut CrateIr,
    ) -> CordialResult<()> {
        // Gated code is analysed by changing the database's cfg input, which
        // needs the exclusive borrow the ordinary pass does not have.
        // A process that takes up a run an earlier one began skips what that one finished.
        // The contexts and the leaf files are read in one flipped session when the run can be: the ordinary cfg is put
        // back, what the flips changed forgotten and the maps settled once, and the leaf stage begins from the state
        // the contexts leave. The inventories read what the contexts found and not the leaves, so they come after.
        // A run that can end at the boundary between them (one in processes, for memory) keeps the order that has one.
        #[cfg(feature = "tracing")]
        let leaves_read = {
            let one_session = !(crate::result_store::active() && crate::memory_limit::resumable())
                && !self.unit_is_done("contexts")
                && !self.unit_is_done("leaves");
            if one_session {
                let mut all = paths.to_vec();
                all.extend(super::contexts::leaf_files(graph)?);
                self.with_flips(&all, |session| {
                    if !session.source().unit_is_done("contexts") {
                        let _contexts = crate::Segment::begin("contexts");
                        session.project_contexts(paths, outline.functions(), graph)?;
                        let _store = crate::Segment::begin("store");
                        session.source().stage_done(graph, None, "contexts");
                    }
                    crate::process_memory::log("cfg contexts done");
                    {
                        let _leaves = crate::Segment::begin("leaves");
                        session.project_leaves(graph)?;
                        let _store = crate::Segment::begin("store");
                        session.source().stage_done(graph, None, "leaves");
                    }
                    crate::process_memory::log("leaf functions done");
                    Ok(())
                })?;
                true
            } else {
                self.project_contexts_stage(paths, outline, graph)?;
                false
            }
        };
        #[cfg(not(feature = "tracing"))]
        self.project_contexts_stage(paths, outline, graph)?;
        #[cfg(feature = "tracing")]
        {
            if !self.unit_is_done("tracing-inventories") {
                let _inventories = crate::Segment::begin("inventories");
                {
                    let _prime = crate::Segment::begin("prime");
                    self.prime_tracing_inventories(outline);
                }
                {
                    let _project = crate::Segment::begin("project");
                    self.project_tracing_inventories(outline, graph)?;
                }
                let _store = crate::Segment::begin("store");
                self.stage_done(graph, None, "tracing-inventories");
            }
            crate::process_memory::log("tracing inventories done");
            if !leaves_read && !self.unit_is_done("leaves") {
                let _leaves = crate::Segment::begin("leaves");
                self.project_leaves(graph)?;
                let _store = crate::Segment::begin("store");
                self.stage_done(graph, None, "leaves");
            }
            crate::process_memory::log("leaf functions done");
            super::footprint::log(&mut self.db, "leaf functions done");
            let observability = crate::Segment::begin("observability_calls");
            self.project_observability_calls(outline, graph)?;
            drop(observability);
            crate::process_memory::log("observability calls done");
        }
        Ok(())
    }

    /// Run the contexts in their own session when no leaf pass shares it.
    fn project_contexts_stage(
        &mut self,
        paths: &[PathBuf],
        outline: &declarations::Outline,
        graph: &mut CrateIr,
    ) -> CordialResult<()> {
        if !self.unit_is_done("contexts") {
            let _contexts = crate::Segment::begin("contexts");
            self.project_contexts(paths, outline.functions(), graph)?;
            let _store = crate::Segment::begin("store");
            self.stage_done(graph, None, "contexts");
        }
        crate::process_memory::log("cfg contexts done");
        Ok(())
    }

    #[instrument(level = "debug", skip_all, err(level = "warn"))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    fn project_attached(
        &self,
        target: &crate::CrateTarget,
        paths: &[PathBuf],
        policy_paths: &[PathBuf],
        #[cfg(feature = "cfg_hygiene")] declarations: crate::ir::SourcePolicyInventory,
    ) -> CordialResult<(CrateIr, declarations::Outline)> {
        let mut graph = CrateIr::new(target.crate_name());
        selection::target_attributes(target, &mut graph)?;
        #[cfg(any(
            feature = "allows",
            feature = "cfg_hygiene",
            feature = "cfg_scatter",
            feature = "glob_imports",
            feature = "inline_tests",
            feature = "modularity",
            feature = "pageantry",
            feature = "derives",
            feature = "visibility",
            feature = "cli_layout"
        ))]
        let mut policies = {
            #[cfg(feature = "cfg_hygiene")]
            {
                declarations
            }
            #[cfg(not(feature = "cfg_hygiene"))]
            {
                crate::ir::SourcePolicyInventory::default()
            }
        };
        #[cfg(feature = "visibility")]
        policies.set_visibility(
            target.crate_root(),
            self.project_visibility(target.crate_root())?,
        );
        #[cfg(feature = "cli_layout")]
        policies.set_cli_layout(
            target.crate_root(),
            self.project_cli_layout(target.crate_root(), target.crate_name())?,
        );
        #[cfg(feature = "tracing")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_OBSERVABILITY,
            serde_json::to_value(self.project_observability(target.crate_root(), None, &mut |_, _| false)?)?,
        )?;
        #[cfg(feature = "verus_ir")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_VERUS,
            serde_json::to_value(self.project_verus(target.crate_root())?)?,
        )?;
        #[cfg(feature = "panics")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_PANICS,
            serde_json::to_value(self.project_panics(
                target.crate_root(),
                #[cfg(feature = "verus_ir")]
                &crate::IrView::source_verus(&graph)?.facts(),
            )?)?,
        )?;
        #[cfg(feature = "antipatterns")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ANTIPATTERNS,
            serde_json::to_value(self.project_antipatterns(target)?)?,
        )?;
        #[cfg(feature = "error_sites")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ERROR_SITES,
            serde_json::to_value(self.project_error_sites(target.crate_root())?)?,
        )?;
        #[cfg(feature = "error_chain")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ERROR_CHAINS,
            serde_json::to_value(self.project_error_chains(target.crate_root())?)?,
        )?;
        #[cfg(feature = "internal_error_chain")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ERROR_TYPES,
            serde_json::to_value(self.project_error_types(target.crate_root())?)?,
        )?;
        #[cfg(feature = "internal_error_chain")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ERROR_COMPLIANCE,
            serde_json::to_value(self.project_error_compliance(target)?)?,
        )?;
        #[cfg(feature = "internal_error_chain")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ERROR_SIGNATURES,
            serde_json::to_value(self.project_error_signatures(target.crate_root())?)?,
        )?;
        #[cfg(feature = "internal_error_chain")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ERROR_ARCHITECTURE,
            serde_json::to_value(self.project_error_architecture(target)?)?,
        )?;
        #[cfg(feature = "internal_error_chain")]
        graph.set_attr(
            graph.root(),
            crate::ir::ATTR_SOURCE_ERROR_APPLY,
            serde_json::to_value(self.project_error_apply(target.crate_root())?)?,
        )?;
        let (snapshots, outline) =
            self.project_declarations(target.crate_root(), paths, &mut graph)?;
        #[cfg(any(
            feature = "allows",
            feature = "cfg_hygiene",
            feature = "cfg_scatter",
            feature = "glob_imports",
            feature = "inline_tests",
            feature = "modularity",
            feature = "pageantry",
            feature = "derives",
            feature = "visibility",
            feature = "cli_layout"
        ))]
        let snapshots = {
            let mut snapshots = snapshots;
            for path in policy_paths {
                let key = scan_queries::ScanKey::new(
                    &self.db,
                    self.file_id(path)?,
                    path.clone(),
                    PathBuf::new(),
                    target.crate_root().to_path_buf(),
                    String::new(),
                    false,
                );
                let (part, snapshot) = match ra_ap_hir::attach_db(&self.db, || scan_queries::policy_file(&self.db, key)) {
                    Some(found) => (found.part().clone(), found.snapshot().clone()),
                    // The query declines a file that does not parse; the direct
                    // path reports why.
                    None => {
                        let sema = ra_ap_hir::Semantics::new(&self.db);
                        let source = self.policy_source(path, &sema)?;
                        (
                            crate::ir::SourcePolicyInventory::native_file_part(
                                &source,
                                target.crate_root(),
                            )?,
                            crate::FileSnapshot::new(
                                source.path().to_path_buf(),
                                source.source_digest(),
                            ),
                        )
                    }
                };
                policies.absorb(part);
                if !snapshots
                    .iter()
                    .any(|existing| existing.path() == snapshot.path())
                {
                    snapshots.push(snapshot);
                }
            }
            policies.sort();
            graph.set_attr(
                graph.root(),
                crate::ir::ATTR_SOURCE_POLICY_INVENTORY,
                serde_json::to_value(policies)?,
            )?;
            snapshots
        };
        #[cfg(not(any(
            feature = "allows",
            feature = "cfg_hygiene",
            feature = "cfg_scatter",
            feature = "glob_imports",
            feature = "inline_tests",
            feature = "modularity",
            feature = "pageantry",
            feature = "derives",
            feature = "visibility",
            feature = "cli_layout"
        )))]
        let _ = policy_paths;
        graph.set_attr(
            graph.root(),
            crate::ATTR_SEMANTIC_SNAPSHOT,
            serde_json::to_value(crate::SemanticSnapshot::new(
                self.revision,
                snapshots,
                self.projection_context()?,
            ))?,
        )?;
        Ok((graph, outline))
    }
}
