#![doc = include_str!("../docs/library-overview.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#[cfg(any(feature = "amenable_std", feature = "antipatterns"))]
mod amenable_dump_registry;
mod base_state;
mod cargo_meta;
pub use process_memory::cpu_ms as cpu_ms_of_process;
pub use cargo_meta::{MetadataKind, workspace_metadata, workspace_metadata_using};
#[cfg(feature = "rustdoc")]
mod cargo_rustdoc;
mod clean;
#[cfg(feature = "cli")]
mod cli;
mod config;
#[cfg(any(
    feature = "_quality_support",
    feature = "impl_coverage",
    feature = "shadow",
    feature = "trenchcoat",
    feature = "homecoming_std"
))]
mod csv_row;
#[cfg(feature = "elicitation")]
mod digest;
mod enricher;
mod error;
mod etiquette;
mod etiquettes;
mod exceptions;
mod export;
#[cfg(feature = "impl_coverage")]
mod feature_probe;
mod filter;
#[cfg(feature = "homecoming_std")]
mod framework_std;
mod hooks;
pub mod host;
mod ir;
mod isolation;
mod eviction_demand;
mod live_status;
mod loader;
mod memory_limit;
mod objects;
pub mod perf;
mod plugin;
mod plugins;
mod process_memory;
pub mod profiling;
mod progress;
#[cfg(any(feature = "impl_coverage", feature = "amenable_std"))]
mod proof_harness;
mod reporter;
mod result_store;
mod run_cache;
mod run_metrics;
mod segment;
/// Rustdoc JSON inventory helpers used by coverage etiquettes.
#[cfg(feature = "rustdoc")]
pub mod rustdoc;
#[cfg(feature = "rustdoc")]
mod rustdoc_loader;
mod session;
mod source_write;
mod storage;
mod store;
mod store_lock;
mod sync;
mod targets;
#[doc(hidden)]
pub mod testing;
mod tier;
mod tracing_init;
mod transform;
#[cfg(feature = "verus_ir")]
mod verus_ir;
mod worker_pool;
#[cfg(feature = "quality")]
mod worklist;

#[cfg(feature = "dependency_freshness")]
pub use etiquettes::DEPENDENCY_FRESHNESS_ETIQUETTE;
#[cfg(feature = "impl_coverage")]
pub use etiquettes::IMPL_COVERAGE_ETIQUETTE;
#[cfg(feature = "trenchcoat")]
pub use etiquettes::TRENCHCOAT_ETIQUETTE;
#[cfg(feature = "allows")]
pub use etiquettes::allows::{
    ALLOWS_ETIQUETTE, AllowInventoryEnricher, AllowRuleId, AllowSiteRecord,
    scan_rust_source as scan_allows_rust_source,
};
#[cfg(feature = "antipatterns")]
pub use etiquettes::antipatterns::{
    ANTIPATTERNS_ETIQUETTE, AntipatternRuleId, AntipatternSiteRecord, AntipatternWorkspaceFacts,
    ContractRecordDump, ContractRecordDumpBuilder, scan_creusot_contract_bounds_source,
    scan_kani_contract_bounds_source, scan_rust_source as scan_antipatterns_rust_source,
    scan_rust_source_with_skip_paths as scan_antipatterns_rust_source_with_skip_paths,
    scan_rust_source_with_static_ref_strategy as scan_antipatterns_rust_source_with_static_ref_strategy,
    scan_rust_source_with_strategies as scan_antipatterns_rust_source_with_strategies,
    scan_verus_contract_bounds_source,
};
#[cfg(feature = "cfg_hygiene")]
pub use etiquettes::cfg_hygiene::{
    CFG_HYGIENE_ETIQUETTE, CfgHygieneInventoryEnricher, CfgHygieneRuleId, CfgHygieneSiteRecord,
    CfgNameOccurrence, all_verifier_names, declared_names_for_crate, expected_verifier_for,
    scan_rust_source as scan_cfg_hygiene_rust_source,
};
#[cfg(feature = "cli_layout")]
pub use etiquettes::cli_layout::{
    CLI_LAYOUT_ETIQUETTE, CliLayoutId, CliLayoutInventoryEnricher, CliLayoutRecord,
    select_cli_layout_records,
};
#[cfg(feature = "crate_attrs")]
pub use etiquettes::crate_attrs::{
    CRATE_ATTRS_ETIQUETTE, CrateAttrsApplySummary, CrateAttrsRuleId, CrateAttrsSiteRecord,
    library_root_rs, run_crate_attrs_apply, scan_crate_attrs,
};
#[cfg(feature = "creusot_diagnostics")]
pub use etiquettes::creusot_diagnostics::{
    CREUSOT_DIAGNOSTICS_ETIQUETTE, CreusotDiagnosticRecord, CreusotDiagnosticRuleId,
    crate_is_creusot_target, parse_creusot_compiler_output, scan_crate_creusot_diagnostics,
};
#[cfg(feature = "derives")]
pub use etiquettes::derives::{
    DERIVES_ETIQUETTE, DeriveInventoryEnricher, DeriveRuleId, DeriveSiteRecord, PathInclusionFacts,
    scan_rust_source as scan_derives_rust_source,
};
#[cfg(feature = "doc_warnings")]
pub use etiquettes::doc_warnings::{
    DOC_WARNINGS_ETIQUETTE, DocWarningRecord, DocWarningRuleId, cargo_doc_units, doc_toolchain, parse_doc_compiler_output,
    scan_crate_doc_warnings,
};
#[cfg(feature = "error_chain")]
pub use etiquettes::error_chain::{
    ATTR_SOURCE_ERROR_CHAINS, ERROR_CHAIN_ETIQUETTE, ErrorChainProbeId, ErrorChainRecord,
    ErrorChainsFile, SourceErrorChains, probe_counts,
};
#[cfg(feature = "error_sites")]
pub use etiquettes::error_sites::{
    ATTR_SOURCE_ERROR_SITES, ERROR_SITES_ETIQUETTE, ErrorOriginClass, ErrorSiteKind,
    ErrorSiteRecord, ErrorSiteScanRow, ErrorSitesFile, ForeignTypeConfidence,
    PartitionedErrorSiteRow, SourceErrorSites, infer_foreign_error_type,
    partition_error_site_records, partition_error_site_row,
    scan_rust_source as scan_error_sites_rust_source,
};
#[cfg(feature = "feature_warnings")]
pub use etiquettes::feature_warnings::{
    FEATURE_WARNINGS_ETIQUETTE, FeatureSet, FeatureWarningRecord, FeatureWarningRuleId, Gate,
    HackRun, failure_advice, parse_cargo_hack_output, parse_cargo_hack_run, records_from_run,
    scan_crate_feature_warnings, suggest_gate,
};
#[cfg(feature = "foreign_error_attenuation")]
pub use etiquettes::foreign_error_attenuation::{
    FOREIGN_ERROR_ATTENUATION_ETIQUETTE, ForeignErrorAttenuationReport, ForeignErrorHandlingClass,
    WorkspaceForeignErrorAttenuationSummary, build_foreign_error_attenuation_report,
    build_workspace_foreign_error_attenuation_summary,
};
#[cfg(feature = "foreign_error_types")]
pub use etiquettes::foreign_error_types::{
    ErrorSitePartitionReport, FOREIGN_ERROR_TYPES_ETIQUETTE, ForeignErrorTypeRecord,
    ForeignErrorTypeReport, WorkspaceForeignErrorTypeSummary, build_error_site_partition_report,
    build_foreign_error_type_report, build_workspace_foreign_error_type_summary,
};
#[cfg(feature = "glob_imports")]
pub use etiquettes::glob_imports::{
    GLOB_IMPORTS_ETIQUETTE, GlobImportInventoryEnricher, GlobImportRuleId, GlobImportSiteRecord,
    scan_rust_source as scan_glob_imports_rust_source,
};
#[cfg(feature = "inline_tests")]
pub use etiquettes::inline_tests::{
    INLINE_TESTS_ETIQUETTE, InlineTestInventoryEnricher, InlineTestRuleId, InlineTestSiteRecord,
    scan_rust_source as scan_inline_tests_rust_source,
};
#[cfg(feature = "internal_error_chain")]
pub use etiquettes::internal_error_chain::{
    ErrorConversionSite, ErrorConversionSiteKind, ErrorConversionUnit, ErrorEdgeEvidence,
    ErrorEdgeField, ErrorEdgeStorage, ErrorEdgeTarget, ErrorEdgeTargetKind, ErrorFieldApplyBlocker,
    ErrorFieldApplyBlockerReason, ErrorFieldApplyRepair, ErrorFieldApplySummary,
    ErrorFileApplySummary, ErrorFromEvidence, ErrorSourceMethodEvidence, ErrorTryEvidence,
    ErrorTryScope, INTERNAL_ERROR_CHAIN_ETIQUETTE, InternalErrorChainScanReport,
    InternalErrorComplianceFinding, InternalErrorComplianceId, InternalErrorComplianceReport,
    InternalErrorNodeClass, InternalErrorTypeNode, InternalErrorTypeProbeId, SignatureChainCheck,
    SignatureChainStatus, WorkspaceInternalErrorChainSummary,
    build_workspace_internal_error_chain_summary, run_error_field_apply, run_error_file_apply,
};
#[cfg(feature = "modularity")]
pub use etiquettes::modularity::{
    MODULARITY_ETIQUETTE, ModularityInventoryEnricher, ModularityKind, ModuleHierarchyNode,
    ModuleSizeInput, ModuleSizeStats, OrderBand, SiblingImbalance, UnaryNest,
    build_module_hierarchy, fat_leaves, library_branches, lopsided_siblings, order_bands,
    scan_rust_source as scan_modularity_rust_source, top_heavy_parents, unary_nests,
};
#[cfg(feature = "pageantry")]
pub use etiquettes::pageantry::{
    PAGEANTRY_ETIQUETTE, PageantryInventoryEnricher, PageantryRuleId,
    scan_rust_source as scan_pageantry_rust_source,
};
#[cfg(feature = "panics")]
pub use etiquettes::panics::{
    PANICS_ETIQUETTE, PanicApplyBlocker, PanicApplyRepair, PanicApplySite, PanicApplySummary,
    PanicKind, PanicSiteRecord, run_panic_apply,
};
#[cfg(feature = "tracing")]
pub use etiquettes::tracing::{
    ATTR_SOURCE_OBSERVABILITY, ATTR_SOURCE_TRACING_INVENTORY, BoundaryRuleId, BoundarySiteRecord,
    FnContext, FunctionComplexity, FunctionKind, FunctionRole, InstrumentApplySummary,
    InstrumentGap, PrintRuleId, PrintSiteRecord, SourceObservability, SourceTracingFunction,
    SourceTracingInventory, SubscriberRuleId, SubscriberSiteRecord, TRACING_ETIQUETTE,
    VisibilityLabel, parse_tracing_instrument_checklist, parse_tracing_instrument_checklist_text,
    run_tracing_instrument_apply, tracing_boundary_findings, tracing_print_findings,
    tracing_subscriber_findings,
};
#[cfg(feature = "verus_warnings")]
pub use etiquettes::verus_warnings::{
    VERUS_WARNINGS_ETIQUETTE, VerusWarningRecord, VerusWarningRuleId, crate_is_verus_target,
    parse_verus_compiler_output,
};
#[cfg(feature = "visibility")]
pub use etiquettes::visibility::{
    VISIBILITY_ETIQUETTE, VisibilityFacts, VisibilityInventoryEnricher, VisibilityKind,
    VisibilityModule, VisibilityRecord, VisibilityRuleId, select_visibility_records,
};
#[cfg(feature = "cfg_scatter")]
pub use etiquettes::{
    CFG_SCATTER_ETIQUETTE, CfgScatterGroup, CfgScatterInventoryEnricher, CfgSiteKind,
    CfgSiteOccurrence, scan_cfg_scatter_rust_source,
};
#[cfg(feature = "proof_patterns")]
pub use etiquettes::{
    PROOF_PATTERNS_ETIQUETTE, ProofPatternKind, ProofPatternRecord, proof_pattern_records,
};
#[cfg(feature = "_etiquette_plugins")]
pub use etiquettes::{STALE_EXCEPTIONS_ETIQUETTE, StaleExceptionFinding};
#[cfg(feature = "internal_error_chain")]
pub use ir::{
    ATTR_SOURCE_ERROR_APPLY, ATTR_SOURCE_ERROR_ARCHITECTURE, ATTR_SOURCE_ERROR_COMPLIANCE,
    ATTR_SOURCE_ERROR_SIGNATURES, ATTR_SOURCE_ERROR_TYPES, ErrorApplyFile, ErrorComplianceFile,
    ErrorSignatureAssessment, ErrorTypeSourceNode, ErrorTypesFile, SourceErrorApply,
    SourceErrorArchitecture, SourceErrorCompliance, SourceErrorSignatures, SourceErrorTypes,
};
#[cfg(feature = "verus_ir")]
pub use ir::{ATTR_SOURCE_VERUS, SourceVerus, VerusFile};
#[cfg(feature = "verus_ir")]
pub use verus_ir::{
    VerusCrateIr, VerusEnumFacts, VerusEnumVariantFacts, VerusFnFacts, VerusFnMode, VerusPanicKind,
    VerusPanicSite, VerusPublish,
};
#[cfg(feature = "shadow")]
mod shadow;
#[cfg(feature = "cli")]
pub use cli::{Cli, Commands};
#[cfg(feature = "elicitation")]
pub use digest::{
    ShadowCoreSupportDigest, ShadowCoreSupportStatus, ShadowCoreSupportSummary,
    TrackedTargetRosterDigest, build_shadow_core_support_digest,
    render_shadow_core_support_summary_section, render_tracked_target_roster_markdown,
};
pub use enricher::ScopeEnricher;
#[cfg(feature = "trenchcoat")]
pub use enricher::TrenchcoatEnricher;
#[cfg(feature = "_quality_support")]
pub use enricher::resolve_source_path;
#[cfg(feature = "_attribute_scan")]
pub use enricher::{AttributeEnricher, member_crate_root, resolve_parent};
#[cfg(feature = "error_sites")]
pub use enricher::{ERROR_IR_ENRICHERS, ErrorFlowEnricher, error_ir_enricher_ids};
#[cfg(feature = "impl_coverage")]
pub use enricher::{
    FeatureProbeEnricher, ProofHarnessEnricher, TraitImplEnricher, WrapperCoverageEnricher,
};
pub use enricher::{PathIndexEnricher, SynDocLinkEnricher, syn_doc_peer};
#[cfg(feature = "shadow")]
pub use enricher::{
    ShadowLinkEnricher, ShadowMapEntry, discover_same_crate_shadow_pairs, load_shadow_map,
    resolve_shadow_entries,
};
pub use error::{CordialError, CordialErrorKind, CordialResult};
pub use etiquette::{
    After, BUILT_IN_ORDER, Before, BeforeMirror, DERIVE_RULE_IDS, Etiquette, EtiquetteExplain,
    EtiquetteHooks, EtiquetteRuleExplain, IntoEtiquette, LintConstraint, LintOrder, OrderExplain,
    QualityAreaSpec, QualityChecklistSpec, QualityEtiquette, QualityReportArea, StaticEtiquette,
    StaticQualityEtiquette, count_open_category, count_open_rule, finding_field, lookup_etiquette,
    open_findings, render_explain_list, render_explain_page,
};
#[cfg(feature = "shadow")]
pub use etiquettes::SHADOW_ETIQUETTE;
#[cfg(feature = "elicitation")]
pub use etiquettes::coverage_etiquettes;
#[cfg(feature = "amenable_std")]
pub use etiquettes::framework_std::{AMENABLE_STD_ETIQUETTE, AmenableStdReporter};
pub use etiquettes::quality_etiquettes;
#[cfg(feature = "amenable_ext")]
pub use etiquettes::{AMENABLE_EXT_JIFF_ETIQUETTE, ExtReporter};
pub use eviction_demand::{EvictionDemand, let_go_in_order};
pub use live_status::{LiveLayer, LiveStatus, live_filter};
pub use segment::{ScopeGuard, Segment};
pub use memory_limit::{
    ALLOCATOR_OVERHEAD_PERCENT, Backoff, Budget, CHECKPOINT_AFTER_CHUNKS_VARIABLE,
    CHECKPOINT_AFTER_STAGES_VARIABLE, CHECKPOINT_PERCENT, DEFAULT_MEMORY_LIMIT,
    FIRST_GROWTH_KIB, FUTILE_KIB, Footprint, FootprintOnDrop,
    MEMORY_LIMIT_EXIT, MEMORY_RESUME_EXIT, MemoryLimit, Pressure, RESUMABLE_VARIABLE,
    ROOM_LEAST_BYTES, ROOM_PERCENT, WORKER_KIB, available_memory, budget_of,
    budget_with_room, checkpoint_due, checkpoint_line_bytes, checkpoint_requested, enforce,
    exceeds, feel_pressure, feel_pressure_at, footprint_of, functions_within,
    hold_lru_values_unless_pressed, judge, judge_level, log_footprint, meter_of, nearing, no_room,
    no_room_exit, over_budget, parse_limit,
    parse_meminfo, parse_size, pressure, pressured, release_scaffolding_every_kib,
    relieved, resolve as resolve_memory_limit,
    resolve_target as resolve_memory_target, resolve_with as resolve_memory_limit_with,
    scaffolding_step_kib, scaffolding_to_go, workers_at, workers_within,
};
#[cfg(all(feature = "rustdoc", feature = "impl_coverage"))]
pub use plugin::classify_elicit_complete_gap;
#[cfg(feature = "elicitation")]
pub use plugin::{
    ELICITATION_INTERFACE_SHADOW_CRATES, ELICITATION_TRACKED_TARGETS, ElicitationTargetProvider,
    ElicitationTrackedTarget, ShadowPair, TrackedTargetRosterGap, active_tracked_targets,
    compare_tracked_target_roster, discover_active_shadow_pairs, is_interface_shadow_crate,
    tracked_target_for_shadow, tracked_target_for_upstream,
};
pub use plugin::{
    ErrorHandling, ErrorHandlingLayers, ErrorHandlingPolicy, ErrorScope, ErrorScopeProvider,
    ErrorSurface, EtiquettePlugin, Plugin, PluginCategory, StandardErrorHandlingPolicy,
    StaticPlugin, StrategicPlugin, StrategicPortfolio, Strategy,
    WorkspaceMembersErrorScopeProvider, etiquettes_from_plugins, plugins_in_category,
    selected_plugins,
};
#[cfg(feature = "amenable_ext")]
pub use plugins::{AMENABLE_EXT_COVERAGE, AmenableExtCoverage};
#[cfg(feature = "amenable_std")]
pub use plugins::{AMENABLE_STD_COVERAGE, AmenableStdCoverage};
#[cfg(feature = "elicitation")]
pub use plugins::{ELICITATION_COVERAGE, ElicitationCoverage};
#[cfg(any(feature = "error_sites", feature = "panics"))]
pub use plugins::{
    STANDARD_ERROR_HANDLING, StandardErrorHandling, error_handling_only_plugins,
    error_handling_plugins, standard_error_handling_etiquettes,
};
pub use plugins::{
    all_etiquettes_from_plugins, all_plugins, coverage_only_plugins, coverage_plugins,
    quality_only_plugins, quality_plugins,
};
pub use run_metrics::{
    FOOTPRINT_VARIABLE, MetricsLayer, QUERY_STEPS_VARIABLE, RunMetrics,
    keep_at as keep_run_metrics_at, metrics_filter, metrics_filter_with, read as read_run_metrics,
    write as write_run_metrics, write_ended as write_ended_run_metrics,
};
pub use tracing_init::{
    LOG_SPANS_VARIABLE, TestProfileGuard, init_cli_tracing, init_tracing, install_panic_event, profile_test,
    span_events, tracing_fmt_layer,
};
// `homecoming_std` re-exports live in one block (see docs/planning/cfg-scatter-etiquette.md)
// even though they source from several internal modules.
pub use base_state::{
    BASE_VARIABLE, directory as base_directory, ensure as ensure_base, is_ready as base_is_ready,
};
#[cfg(all(feature = "rustdoc", feature = "shadow"))]
pub use cargo_rustdoc::{
    build_active_shadow_deps, build_all_active_shadow_deps, build_shadow_dep_rustdoc,
    resolve_shadow_dep_build_config,
};
pub use clean::{
    CleanFailure, CleanPath, CleanPlan, CleanReport, CleanScope, SkippedStore, plan_clean,
    run_clean, run_clean_with_progress,
};
pub use config::{
    AntipatternsConfig, CfgHygieneThresholds, CfgScatterThresholds, CordialConfig,
    CrateAttrsThresholds, CreusotDiagnosticsThresholds, DependencyFreshnessThresholds,
    DerivesThresholds, DocWarningsThresholds, ErrorFieldStrategy, EtiquetteGate,
    FeatureWarningsThresholds, HotpathConfig, InternalErrorChainThresholds, LintLocation,
    LintPathBase, LintPathPolicy, LintPolicy, ModularityThresholds, PageantryThresholds,
    StaticRefPolicy, StaticRefStrategy, TierConfig, TomlConfigured, TracingBoundaryPolicy,
    TracingStdioPolicy, TracingSubscriberPolicy, TracingThresholds, VisibilityThresholds,
    WorklistSettings, load_cordial_config, load_derives_thresholds, load_session_config,
    load_visibility_thresholds,
};
pub use exceptions::{
    AddExceptionOutcome, CoverageSkipEntry, DEFAULT_EXCEPTIONS_REGISTRY, ExceptionEntry,
    ExceptionSelector, ExceptionSet, ExceptionUpdate, RemoveExceptionOutcome, StaleException,
    UpdateExceptionOutcome, add_coverage_skip, add_exception, apply_exception_sets,
    backup_exception_files, coverage_skip_file_path, exception_file_path, load_exception_files,
    load_exceptions, remove_exception, resolve_exceptions_root, stale_exceptions, update_exception,
};
pub use export::{SurrealEdge, SurrealGraphExport, SurrealNode, surreal_statements};
pub use filter::NamedRunFilter;
pub use hooks::{
    AssessView, Assessor, EnrichView, IrEnricher, LoadContext, Loader, Probe, ProbeView,
    RenderView, Reporter, SourceEnrichView, SourceEnricher, WorkspaceAssessView, WorkspaceAssessor,
};
pub use ir::{
    ATTR_BINARY_ENTRY_PATHS, ATTR_CARGO_MANIFEST_SNAPSHOT, ATTR_CRATE_KINDS, ATTR_EXTERNAL_CALLS,
    ATTR_FUNCTION_CALL_FLOW, ATTR_FUNCTION_ERROR_FAMILY, ATTR_FUNCTION_LOCATION,
    ATTR_FUNCTION_SOURCE_SYNTAX, ATTR_IR_ORIGIN, ATTR_LEAF_FUNCTIONS, ATTR_SEMANTIC_ACTIVITY,
    ATTR_SEMANTIC_CONTEXT_FUNCTIONS, ATTR_SEMANTIC_CONTEXT_PLAN, ATTR_SEMANTIC_FUNCTION,
    ATTR_SEMANTIC_SNAPSHOT, ATTR_SOURCE_ATTRIBUTE, ATTR_SOURCE_CONTEXT_ATTRIBUTES, ATTR_SOURCE_FILE_ATTRIBUTES, SourceContextAttributes,
    ATTR_SOURCE_MODULE_SCOPE, ATTR_SYN_DOC_PEER, ATTR_TRAIT_IMPLEMENTATION, AttrKey, AttrValue,
    BasicQuery, CallResolutionFailure, CrateIr, CrateIrSnapshot, CrateKind, CrateView,
    CrateViewMut, DeclaredFunctionOutput, EdgeKind, EdgeWeight, ErrorFamilyBasis, ErrorFamilyGap,
    ErrorFamilyGapReason, ErrorFamilyMember, ExternalCall, FileSnapshot, FunctionBoundary,
    FunctionCallFlow, FunctionCallSyntax, FunctionErrorFamily, FunctionLocation,
    FunctionNestedScope, FunctionReturn, FunctionReturnFlow, FunctionSourceSyntax,
    FunctionSuccessExit, FunctionTail, FunctionUnwrapSyntax, IrIndexes, IrMut, IrView, ItemKind,
    LeafFunction, NestedScopeKind, NodeId, NodeKind, NodeView, NodeWeight, ORIGIN_RUSTDOC,
    ORIGIN_SOURCE, PanicSitesQuery, QualifiedPath, Query, QueryBuilder, ResolvedFunctionCall,
    ReturnValue, SemanticCall, SemanticCallOrigin, SemanticCallResolution, SemanticCallTarget, SemanticCallee,
    SemanticCapability,
    SemanticConfigurationInput, SemanticContextFunction, SemanticContextGap, SemanticContextKey,
    SemanticContextPlan, SemanticCrateContext, SemanticFeatures, SemanticFormattingRole,
    FactPart, SemanticCoverage, SemanticFunction, SemanticGap, SemanticGapReason, SemanticItemId,
    SemanticMacroCall, SemanticPackageContext, SemanticParameter,
    SemanticResultRecording, SemanticReturnContract, SemanticReturnRecording, SemanticReturnShape,
    SemanticSnapshot, SemanticType, SemanticWorkspaceContext, SourceAttribute,
    SourceAttributeArgument, SourceAttributeArguments, SourceAttributedItem, SourceByteRange,
    SourceCallResolution, SourceCallUse, SourceCrateLints, SourceEntryContract,
    SourceFileAttributes, SourceInstrumentSyntax, SourceModuleScope, SourcePathUse,
    SourceResultContract, SourceUseInventory, TraitImplementation, WorkspaceIr,
};
#[cfg(feature = "impl_coverage")]
pub use ir::{
    build_wrapper_coverage_from_hub_ir, collect_trenchcoat_pairs_from_ir, wrapper_maps_equivalent,
};
pub use isolation::{
    MEMORY_STUCK_EXIT, MOST_PROJECTED_PROCESSES, MOST_RESUMES, Next, PROGRESS_VARIABLE, Progress,
    RESERVED_VARIABLE, RESUMES_VARIABLE, STALLS_ALLOWED, drive as drive_resumable, next_after,
    projected_processes, report_progress, reserved_by_driver, stalled_results, taken_up_again,
};
#[cfg(any(feature = "_quality_support", feature = "verus_ir"))]
pub use loader::path_has_fixtures;
pub use loader::{
    CHUNKS, CfgPlanning, ChunkDir, ChunkEntry, ChunkError, ChunkReadError, Chunked, ChunkedReader,
    ContextCrates, ContextFunction, ContextRead, CrateTarget, LoadView, SavedState, SemanticCargoOptions, SourceDatabase, certify_flips, reuse_file_readings, skip_unreached_files,
    SourceFile, SourceLoadView, SourceLoader, SourceSyntax, SyncOutcome, chunked_reader,
    module_path_from_src_file, quality_scan_trees, write_chunked, Prefetch, PrefetchReport, take_file_wait_micros,
};
pub use objects::{
    Artifact, Disposition, FileSpan, Finding, FindingSink, IrAnchor, MapFindingSink, Marker,
    NodeAnchor, Rule, SourceSpan, TextArtifact,
};
pub use process_memory::{MemorySample, sample as memory_sample};
pub use progress::{LineProgress, ProgressSink, ProgressTask, noop_progress};
/// The rust-analyzer syntax crate at the version cordial links, for plugins
/// reading [`SourceSyntax`] trees.
pub use ra_ap_syntax as syntax;
pub use reporter::RollupReporter;
#[cfg(any(
    feature = "homecoming_std",
    feature = "amenable_std",
    feature = "elicitation"
))]
pub use reporter::{
    CoveragePluginSummary, CoverageSummary, build_coverage_summary,
    render_coverage_summary_markdown,
};
#[cfg(feature = "quality")]
pub use reporter::{
    QualityAreaSummary, QualityChecklist, QualityReport, QualityReportReporter,
    build_quality_report, render_quality_report_markdown,
    render_quality_workspace_summary_markdown,
};
pub use result_store::{
    EVIDENCE, RESULT_STORE_VARIABLE, ResultStore, flush_current, install as install_result_store,
};
pub use session::{
    RunAll, RunFilter, RunOutcome, RuntimeSession, STAGES, Session, SessionBuilder, SessionView,
};
pub use storage::{SalsaFootprint, SalsaUsage};
pub use storage::{StoreUsage, store_usage};
pub use store::{StoreLayout, SysrootCache, default_store_home, project_slug_from_path};
pub use store_lock::{SysrootLock, WorklistLock};
pub use tier::{
    BUILTIN_TIER_ASSIGNMENTS, COLD_THRESHOLD, EtiquetteLedgerEntry, GateLedger, HookTiming,
    HookTimings, Tier, TierSelection, WARM_THRESHOLD, assigned_tier, builtin_tier, tier_for_timing,
};
pub use transform::{
    CallerAdaptationBlocker, CallerAdaptationDecision, ClosedPanicBlocker, ClosedPanicDecision,
    ClosedPanicMigration, ErrorContractBroadening, ErrorDeclarationBlocker,
    ErrorDeclarationDecision, ErrorFamilyConflict, ErrorFamilyContract,
    ErrorFamilyDeclarationBlocker, ErrorFamilyDeclarationDecision, ErrorFamilyDisposition,
    ErrorFamilyLayoutDecision, ErrorFamilyLayoutNode, ErrorFamilyLayoutPlan,
    ErrorFamilyRepresentationBlocker, ErrorFamilyRepresentationPlan, ErrorFamilyReuseBlocker,
    ErrorFamilyReuseIssue, ErrorFamilyReusePlan, ErrorFamilyReusePolicy, FailurePropagationBlocker,
    FailurePropagationDecision, FunctionEdit, FunctionEditPlan, GeneratedErrorFamily,
    GeneratedErrorFamilyChild, GeneratedErrorFamilySource, GeneratedErrorNames,
    GeneratedErrorSource, OwnedCallerAdaptation, OwnedErrorDeclaration,
    OwnedErrorFamilyDeclaration, PanicComponentBlocker, PanicComponentDecision,
    PanicComponentPreview, PanicMigrationApplySummary, PanicSiteSelection, ReturnLiftBlocker,
    ReturnLiftDecision, ReturnLiftEdit, ReturnLiftPlan, ReusableErrorFamily, SourceErrorReuse,
    apply_closed_panic_migration, plan_closed_owned_panic_component, plan_closed_owned_panic_group,
    plan_error_family_layout, plan_error_family_representation, plan_error_family_reuse,
    plan_infallible_return_lift, plan_owned_caller_adaptation, plan_owned_error_declaration,
    plan_owned_error_family_declaration, plan_owned_error_group_declaration,
    plan_owned_error_return_lift, plan_owned_main_return_lift, plan_owned_panic_component,
    plan_owned_panic_group, plan_result_unwrap_propagation,
};
pub use worker_pool::{allow as allow_workers, allowed as allowed_workers, pool_size, run_items};
#[cfg(feature = "quality")]
pub use worklist::{
    AmbiguousGroup, AreaScore, BuildRecord, ChecklistSource, ClaimChange, FindingSource, ItemId,
    ItemSource, ItemState, Scorecard, SoftStaleness, Validity, WORKLIST_INSTRUCTIONS, Worklist,
    WorklistItem, render_open, render_stats, render_submit, score, score_verified,
};
#[cfg(feature = "homecoming_std")]
pub use {
    cargo_rustdoc::{
        build_sysroot_libraries, is_std_family_crate, resolve_sysroot_library_manifest,
    },
    etiquettes::framework_std::HOMECOMING_STD_ETIQUETTE,
    plugin::{WorkspaceHub, detect_workspace_hub, discover_workspace_hub},
    plugins::{HOMECOMING_STD_COVERAGE, HomecomingStdCoverage, coverage_plugins_for_hub},
};
// `rustdoc` re-exports live in one block (see docs/planning/cfg-scatter-etiquette.md)
// even though they source from several internal modules.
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
pub use ir::{ATTR_SOURCE_POLICY_INVENTORY, SourcePolicyInventory};
pub use targets::{discover_crate_targets, discover_run_crate_targets};
#[cfg(feature = "rustdoc")]
pub use {
    cargo_rustdoc::{
        BuildArtifact, BuildKind, DocFingerprint, build_workspace_members, nightly_available,
        run_cargo_rustdoc,
    },
    enricher::RustdocStructureEnricher,
    ir::{
        count_type_nodes, mirror_target, rustdoc_item_nodes, type_elicit_complete,
        type_public_methods, type_trait_impls, type_trait_prereqs, type_wraps_foreign,
    },
    plugin::{
        Coverage, CoverageTarget, CoverageTargetKind, ElicitCompleteRequirement, GapContext,
        TargetProvider, TraitRequirement, WorkspaceMembersTargetProvider,
    },
    rustdoc::{
        ELICIT_COMPLETE_SUPERTRAITS, ELICIT_COMPLETE_TRAIT, ElicitCompleteSet, TraitPrereqs,
        WrapperCoverage, WrapperCoverageMap, build_wrapper_coverage_map,
        collect_elicit_complete_paths, collect_trait_prereqs_for_inventory,
        lookup_wrapper_coverage, prereqs_from_trait_shorts,
    },
    rustdoc_loader::{RustdocLoadView, RustdocLoader, resolve_rustdoc_json},
};

#[cfg(feature = "antipatterns")]
pub use ir::{ATTR_SOURCE_ANTIPATTERNS, SourceAntipatterns};
#[cfg(feature = "panics")]
pub use ir::{ATTR_SOURCE_PANICS, PanicProofGraph, SourcePanics};
