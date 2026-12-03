//! Load every target and run its probes.

use std::collections::HashMap;

use tracing::instrument;

use crate::error::{CordialError, CordialResult};

use crate::hooks::{EnrichView, IrEnricher, LoadContext, Loader, Probe, ProbeView};
use crate::ir::{CrateIr, CrateView, CrateViewMut, WorkspaceIr};
#[cfg(any(feature = "derives", feature = "antipatterns"))]
use crate::loader::SourceLoadView;
use crate::loader::{CrateTarget, LoadView, ParsedSourceSession, SourceLoader};
use crate::objects::Marker;

use crate::HookTimings;
use crate::store::StoreLayout;

use crate::session::resolve::select_load_view;
use crate::session::{RunFilter, RuntimeSession, SessionView};

/// The assembled workspace IR and the probe markers found per crate.
#[derive(derive_new::new)]
pub(super) struct LoadedWorkspace {
    workspace: WorkspaceIr,
    markers_by_crate: HashMap<String, Vec<Box<dyn Marker>>>,
}

impl LoadedWorkspace {
    /// Split into the workspace IR and the per-crate markers.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure]
    pub(super) fn into_parts(self) -> (WorkspaceIr, HashMap<String, Vec<Box<dyn Marker>>>) {
        (self.workspace, self.markers_by_crate)
    }
}

#[derive(derive_new::new)]
pub(super) struct LoadingHooks<'a> {
    loaders: &'a [&'a dyn Loader],
    enrichers: &'a [&'a dyn IrEnricher],
    probes: &'a [&'a dyn Probe],
    /// Whether a selected etiquette reads semantic facts of cfg-gated code.
    gated_semantics: bool,
}

/// Begin the run's source session without loading the workspace.
///
/// The results of a run are kept under a digest of everything that shaped them.
/// When this run's inputs have the same digest, the cached results stand in for
/// the analysis and the workspace is never loaded; otherwise it loads when the
/// first target needs projecting, and the results are recorded for the next run.
/// Gated code is analysed only when a selected etiquette reads its facts.
#[instrument(level = "debug", skip(session, store, timings), err(level = "warn"))]
#[hotpath::measure]
fn begin_database(
    session: &RuntimeSession,
    store: &StoreLayout,
    gated_semantics: bool,
    timings: &mut HookTimings,
) -> CordialResult<ParsedSourceSession> {
    let planning = if gated_semantics {
        crate::CfgPlanning::Automatic
    } else {
        crate::CfgPlanning::Explicit
    };
    let task = session
        .progress()
        .spinner("Checking for cached results".to_string());
    let config = crate::config::load_session_config(session);
    let reuse = *config.reuse_across_edits();
    let cache = timings.measure("pipeline", "result_cache_key", || {
        let options = crate::loader::SemanticCargoOptions::default()
            .with_cfg_planning(planning)
            .with_reuse_across_edits(reuse);
        crate::run_cache::gather(&crate::run_cache::KeyRequest::new(
            session.project_root(),
            format!("{options:?}"),
            Some(store.cache_dir().join("file-digests.json")),
        ))
        .map(|inputs| crate::run_cache::RunCache::open(store, inputs))
    });
    let cache = match cache {
        Ok(cache) => Some(cache),
        Err(error) => {
            // Without a key nothing can be reused, but the run still works.
            tracing::warn!(error = ?error, "cached results unavailable; analysing from scratch");
            None
        }
    };
    task.finish("Checked for cached results".to_string());
    Ok(ParsedSourceSession::begin_deferred(
        session.project_root(),
        planning,
        reuse,
        cache,
    ))
}

#[instrument(
    level = "info",
    skip(session, filter, store, targets, hooks, timings),
    err(level = "warn")
)]
#[hotpath::measure]
pub(super) fn load_and_probe(
    session: &RuntimeSession,
    filter: &dyn RunFilter,
    store: &StoreLayout,
    targets: &[CrateTarget],
    hooks: LoadingHooks<'_>,
    timings: &mut HookTimings,
) -> CordialResult<LoadedWorkspace> {
    let parsed_source_session = begin_database(session, store, hooks.gated_semantics, timings)?;
    // rustdoc needs nothing from the analysis below, so it runs alongside it.
    #[cfg(feature = "doc_warnings")]
    if session.reaches("enrich")
        && hooks.enrichers.iter().any(|enricher| {
            enricher.id() == crate::etiquettes::doc_warnings::DocWarningInventoryEnricher::ID
        })
    {
        let policy = crate::config::load_session_config(session)
            .doc_warnings()
            .clone();
        for target in targets {
            crate::etiquettes::doc_warnings::prefetch_doc_output(
                target.crate_root(),
                target.crate_name(),
                &policy,
            );
        }
    }
    let LoadingHooks {
        loaders,
        enrichers,
        probes,
        gated_semantics: _,
    } = hooks;
    let mut workspace = WorkspaceIr::default();
    #[cfg(feature = "dependency_freshness")]
    if enrichers
        .iter()
        .any(|enricher| enricher.id() == crate::etiquettes::SurveyEnricher::ID)
    {
        let task = session
            .progress()
            .spinner("Preparing dependency freshness survey".to_string());
        let records = timings.measure("pipeline", "dependency_freshness_survey", || {
            crate::etiquettes::survey_workspace_dependency_freshness(
                session.project_root(),
                targets,
                Some(session.store_root()),
            )
        });
        task.finish("Prepared dependency freshness survey".to_string());
        workspace.set_dependency_freshness_records(records?);
    }
    #[cfg(feature = "homecoming_std")]
    {
        let needs_std_inventory = probes.iter().any(|probe| {
            let crate_name = match probe.id() {
                crate::etiquettes::framework_std::HomecomingStdScopeProbe::ID => {
                    Some(crate::framework_std::HOMECOMING_IMPL_CRATE)
                }
                #[cfg(feature = "amenable_std")]
                crate::etiquettes::framework_std::AmenableStdScopeProbe::ID => {
                    Some(crate::framework_std::AMENABLE_IMPL_CRATE)
                }
                _ => None,
            };
            crate_name.is_some_and(|name| targets.iter().any(|target| target.crate_name() == name))
        });
        if needs_std_inventory {
            let task = session
                .progress()
                .spinner("Preparing framework std inventory".to_string());
            let items = timings.measure("pipeline", "framework_std_inventory", || {
                crate::framework_std::load_merged_std_inventory(
                    &crate::store::SysrootCache::default_cache(),
                )
            });
            task.finish("Prepared framework std inventory".to_string());
            workspace.set_framework_std_inventory(items?);
        }
    }
    #[cfg(any(feature = "impl_coverage", feature = "amenable_std"))]
    timings.measure("pipeline", "proof_harness", || {
        crate::session::prepare_workspace_proof_harness(
            &mut workspace,
            session,
            enrichers,
            &probes.iter().map(|probe| probe.id()).collect::<Vec<_>>(),
        )
    })?;
    let mut load_views: HashMap<String, Box<dyn LoadView>> = HashMap::new();
    let mut markers_by_crate: HashMap<String, Vec<Box<dyn Marker>>> = HashMap::new();

    #[cfg(feature = "impl_coverage")]
    if enrichers
        .iter()
        .any(|enricher| enricher.id() == crate::enricher::WrapperCoverageEnricher::ID)
    {
        let task = session
            .progress()
            .spinner("Preparing wrapper coverage".to_string());
        let result = timings.measure("pipeline", "wrapper_coverage", || {
            crate::rustdoc::ensure_workspace_wrapper_coverage(
                &mut workspace,
                session,
                filter,
                loaders,
                enrichers,
            )
        });
        task.finish("Prepared wrapper coverage".to_string());
        result?;
    }
    #[cfg(not(feature = "impl_coverage"))]
    let _ = filter;

    let progress: std::sync::Arc<dyn crate::ProgressTask> =
        std::sync::Arc::from(session.progress().bar(
            "Loading, enriching, and probing crates".to_string(),
            targets.len() as u64 * (loaders.len() + enrichers.len() + probes.len() + 1) as u64,
        ));
    parsed_source_session.set_reporter({
        let task = progress.clone();
        crate::loader::Reporter::new(move |message| task.set_message(message))
    });
    for (index, target) in targets.iter().enumerate() {
        parsed_source_session.more_targets_follow(index + 1 < targets.len());
        let crate_ir = if loaders.iter().any(|loader| loader.id() == SourceLoader::ID) {
            progress.set_message(format!("Building source IR for {}", target.crate_name()));
            let built = timings.measure("pipeline", "source_ir", || {
                parsed_source_session.project_target(target)
            })?;
            session.checkpoint("source_ir")?;
            built
        } else {
            CrateIr::new(target.crate_name())
        };

        #[cfg(feature = "rustdoc")]
        let mut crate_ir = crate_ir;
        for loader in loaders {
            progress.set_message(format!(
                "Loading {} with {}",
                target.crate_name(),
                loader.id()
            ));
            let view = timings.measure("load", loader.id(), || {
                loader.load(LoadContext::new(session, target))
            })?;
            #[cfg(feature = "rustdoc")]
            if view.loader_id() == crate::RustdocLoader::ID
                && let Some(rustdoc) = view.as_any().downcast_ref::<crate::RustdocLoadView>()
            {
                progress.set_message(format!("Building rustdoc IR for {}", target.crate_name()));
                timings.measure("pipeline", "rustdoc_ir", || {
                    rustdoc.populate_ir(&mut crate_ir)
                })?;
            }
            load_views
                .entry(format!("{}:{}", target.crate_name(), loader.id()))
                .or_insert(view);
            progress.inc(1);
        }

        if !workspace.crates().contains_key(target.crate_name()) {
            workspace.insert_crate(crate_ir);
        }

        #[cfg(any(feature = "derives", feature = "antipatterns"))]
        if let Some(source) = load_views
            .get(&format!("{}:{}", target.crate_name(), SourceLoader::ID))
            .and_then(|view| view.as_any().downcast_ref::<SourceLoadView>())
        {
            timings.measure("pipeline", "source_facts", || {
                crate::session::prepare_workspace_source_facts(
                    &mut workspace,
                    source,
                    session,
                    enrichers,
                )
            })?;
            session.checkpoint("source_facts")?;
        }
    }
    #[cfg(any(feature = "derives", feature = "antipatterns", feature = "tracing"))]
    timings.measure("pipeline", "call_graph", || {
        let source = targets.iter().find_map(|target| {
            load_views
                .get(&format!("{}:{}", target.crate_name(), SourceLoader::ID))
                .and_then(|view| view.as_any().downcast_ref::<SourceLoadView>())
        });
        crate::session::prepare_workspace_call_graph(&mut workspace, source, session, enrichers)
    })?;
    session.checkpoint("call_graph")?;
    for target in targets {
        for enricher in enrichers {
            progress.set_message(format!(
                "Enriching {} with {}",
                target.crate_name(),
                enricher.id()
            ));
            let load = select_load_view(*enricher, &load_views, target.crate_name())?;
            let mut view = CrateViewMut::new(&mut workspace, target.crate_name().clone());
            timings.measure("enrich", enricher.id(), || {
                enricher.enrich(EnrichView::new(&mut view, load, session))
            })?;
            progress.inc(1);
        }

        // Workspace facts are already collected, and probes read only IR. Later
        // crates still need their views; this crate has no remaining consumer.
        for loader in loaders {
            load_views.remove(&format!("{}:{}", target.crate_name(), loader.id()));
        }

        if let Some(ir) = workspace.crate_ir_mut(target.crate_name()) {
            ir.drop_decoded_root_attrs();
        }
        session.checkpoint("enrich")?;

        if session.ir_snapshot() {
            progress.set_message(format!("Writing the IR file for {}", target.crate_name()));
            timings.measure("pipeline", "write_ir", || {
                let ir = workspace
                    .crate_ir(target.crate_name())
                    .ok_or_else(|| CordialError::crate_ir_must_exist())?;
                ir.write_cache(&store.ir_cache_path(target.crate_name()))
            })?;
        }
        progress.inc(1);

        let crate_view = CrateView::new(&workspace, target.crate_name().clone());
        for probe in probes {
            progress.set_message(format!(
                "Probing {} with {}",
                target.crate_name(),
                probe.id()
            ));
            let mut found = timings.measure("probe", probe.id(), || {
                probe.probe(ProbeView::new(&crate_view, session))
            })?;
            markers_by_crate
                .entry(target.crate_name().clone())
                .or_default()
                .append(&mut found);
            progress.inc(1);
        }
    }
    session.checkpoint("probe")?;
    progress.finish(format!("Analyzed {} crate(s)", targets.len()));

    Ok(LoadedWorkspace::new(workspace, markers_by_crate))
}
