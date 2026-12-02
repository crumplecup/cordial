//! The numbers a run says about itself are added up as the events happen, kept under names that say
//! what they are about, and written to the store for the performance record.

use cordial::{MetricsLayer, StoreLayout, metrics_filter};
use tracing_subscriber::{Layer, layer::SubscriberExt};

#[test]
fn a_runs_events_are_added_up_by_what_they_are_about() {
    let subscriber =
        tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || {
        for micros in [10_u64, 32] {
            tracing::info!(
                target: "salsa::persistence",
                ingredient = "persisted_evidence",
                memos = 5_u64,
                breadth = "a=1x2 (3)",
                micros,
                "flattened"
            );
        }
        tracing::info!(target: "salsa::persistence", ingredient = "def_map_fingerprint", memos = 7_u64, "flattened");
        tracing::info!(target: "cordial::phase_queries", phase = "Analysing cfg context 12", queries = 100_u64, verified = 4_u64, "phase");
        tracing::info!(target: "cordial::phase_queries", phase = "Analysing cfg context 13", queries = 20_u64, verified = 1_u64, "phase");
        tracing::info!(target: "cordial::audit", audited = 260_u64, mismatched = 0_u64, "audit");
        tracing::debug!(target: "cordial::cache", what = "a definition map", volatile = 0_u64, "fingerprint");
        tracing::debug!(target: "cordial::cache", what = "a definition map", volatile = 3_u64, reasons = ?[("a closure", 3_u32)], "fingerprint");
        tracing::info!(target: "cordial::semantic::fallback", step = "prime", "fell back");
        tracing::debug!(target: "salsa::state_size", ingredient = "ImplId", bytes = 4_096_u64, "share");
        // What the layer is not asked about is not counted, and neither is a level below the one asked for.
        tracing::info!(target: "cordial::keys", queries = 99_u64, "elsewhere");
        tracing::debug!(target: "cordial::audit", audited = 1_000_u64, "too fine");
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied();
    assert_eq!(
        value("persistence.persisted_evidence.memos"),
        Some(10),
        "summed over events"
    );
    assert_eq!(value("persistence.persisted_evidence.micros"), Some(42));
    assert_eq!(value("persistence.persisted_evidence.events"), Some(2));
    assert_eq!(
        value("persistence.def_map_fingerprint.memos"),
        Some(7),
        "by ingredient"
    );
    assert_eq!(
        value("phase_queries.analysing_cfg_context.queries"),
        Some(120),
        "digits do not split a phase"
    );
    assert_eq!(value("phase_queries.analysing_cfg_context.events"), Some(2));
    assert_eq!(value("audit.audited"), Some(260));
    assert_eq!(value("audit.mismatched"), Some(0));
    assert_eq!(value("cache.a_definition_map.volatile"), Some(3));
    assert_eq!(
        value("cache.a_definition_map.events"),
        Some(2),
        "a fingerprint with nothing volatile is counted too"
    );
    assert_eq!(value("semantic.fallback.prime.events"), Some(1));
    assert_eq!(
        value("state_size.implid.bytes"),
        Some(4_096),
        "an ingredient's share of the saved state"
    );
    assert_eq!(
        value("keys.queries"),
        None,
        "a target it is not asked about"
    );
    assert!(
        value("run.queries_executed").is_some(),
        "what the process knows of itself"
    );
    assert_eq!(
        metrics
            .notes()
            .get("persistence.persisted_evidence.breadth")
            .map(String::as_str),
        Some("a=1x2 (3)")
    );
    assert!(
        metrics
            .notes()
            .contains_key("cache.a_definition_map.reasons")
    );
}

/// A run that is ended from outside its own flow (the memory limit stops it where it is) has still
/// said what it had done, and why it ended and what it was doing: that is when the numbers matter.
/// A workspace with hundreds of library crates says a dozen numbers about the definition map of each, and the regions of
/// the run, which say where its time went, come after: they are kept whatever came before.
#[test]
fn the_regions_of_a_run_are_kept_after_the_definition_maps_of_hundreds_of_crates() {
    let subscriber =
        tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || {
        for number in 0..400_u64 {
            // Digits are not part of a name in the metrics, so the crates are told apart by letters.
            let krate = format!("library_{}{}", char::from(b'a' + u8::try_from(number / 26).unwrap_or(0) % 26), char::from(b'a' + u8::try_from(number % 26).unwrap_or(0)));
            tracing::info!(
                target: "cordial::definition_maps",
                krate = krate.as_str(),
                elapsed_ms = 1_u64, expansions = 2_u64, files = 3_u64, held_kib = 4_u64, modules = 5_u64,
                items = 6_u64, macros = 7_u64, impls = 8_u64, traits = 9_u64, uses = 10_u64, derives = 11_u64,
                "a definition map"
            );
        }
        tracing::info!(
            target: "cordial::segment",
            label = "projection/contexts/context/harvest",
            scope = "specimen",
            micros = 1_500_u64,
            queries = 70_u64,
            "a region of the run"
        );
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let regions: Vec<(&String, &u64)> = metrics.values().iter().filter(|(key, _)| key.starts_with("segment.")).collect();
    assert!(
        regions.iter().any(|(key, value)| key.ends_with(".micros") && **value == 1_500),
        "the region's time is kept, of {} names in all: {regions:?}",
        metrics.values().len()
    );
}

#[test]
fn a_run_ended_from_outside_its_flow_still_says_what_it_had_done() {
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::keep_run_metrics_at(&store);
    cordial::write_ended_run_metrics("memory limit", "Saving the analysis state");
    let metrics = cordial::read_run_metrics(&store);
    assert_eq!(metrics.values().get("run.ended.memory_limit"), Some(&1));
    assert_eq!(
        metrics.notes().get("run.ended.during").map(String::as_str),
        Some("Saving the analysis state")
    );
    assert!(metrics.values().contains_key("run.queries_executed"));
}

/// With the steps asked for, the queries Salsa executes are counted by the step of cordial that
/// ran them and by the query, and the most executed are kept in the metrics.
#[test]
fn queries_are_counted_by_the_step_that_asked() {
    let subscriber = tracing_subscriber::registry()
        .with(MetricsLayer.with_filter(cordial::metrics_filter_with(true)));
    tracing::subscriber::with_default(subscriber, || {
        let step = tracing::debug_span!(target: "cordial::specimen", "capability");
        let _inside = step.enter();
        let helper = tracing::debug_span!(target: "cordial::specimen", "node");
        let _helping = helper.enter();
        for _ in 0..3 {
            tracing::info!(target: "salsa::function::execute", "ImplSignature::of_(Id(1))");
        }
        tracing::info!(target: "salsa::function::execute", "AttrFlags::query_(Id(2))");
    });
    tracing::info!(target: "salsa::function::execute", "never counted: nothing asked for it");
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied();
    // The innermost step first, then the one that asked.
    assert_eq!(
        value("steps.node < capability > ImplSignature::of_"),
        Some(3)
    );
    assert_eq!(
        value("steps.node < capability > AttrFlags::query_"),
        Some(1)
    );
}

/// Without the steps asked for, the queries Salsa executes are not looked at: they would cost an
/// event each.
#[test]
fn queries_are_not_counted_unless_asked_for() {
    let subscriber = tracing_subscriber::registry()
        .with(MetricsLayer.with_filter(cordial::metrics_filter_with(false)));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "salsa::function::execute", "Unwatched::query_(Id(9))");
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    assert!(
        metrics
            .values()
            .keys()
            .all(|name| !name.contains("Unwatched"))
    );
}

mod execution_time {
    use cordial::{MetricsLayer, StoreLayout};
    use salsa::{Database, Setter, Storage};
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt;

    #[salsa::input]
    struct Source {
        #[returns(copy)]
        value: u64,
    }

    #[salsa::db]
    #[derive(Clone, Default)]
    struct Db {
        storage: Storage<Self>,
    }

    #[salsa::db]
    impl Database for Db {}

    /// Takes a while on its own.
    #[salsa::tracked(returns(copy))]
    fn the_inner_one(db: &dyn Database, source: Source) -> u64 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        source.value(db)
    }

    /// Takes little on its own and starts the inner one.
    #[salsa::tracked(returns(copy))]
    fn the_outer_one(db: &dyn Database, source: Source) -> u64 {
        the_inner_one(db, source) + 1
    }

    /// With the steps asked for, each query executed says how long it took on its own: what it
    /// started is counted for those, not again for it.
    #[test]
    fn a_query_executed_says_what_it_took_on_its_own() {
        let subscriber = tracing_subscriber::registry()
            .with(MetricsLayer.with_filter(cordial::metrics_filter_with(true)));
        tracing::subscriber::with_default(subscriber, || {
            let mut db = Db::default();
            let source = Source::new(&db, 7);
            assert_eq!(the_outer_one(&db, source), 8);
            // A new revision, asked for by a step of the program, and the queries run again.
            let step = tracing::debug_span!(target: "cordial::specimen", "changing_the_input");
            let _inside = step.enter();
            source.set_value(&mut db).to(9);
            assert_eq!(the_outer_one(&db, source), 10);
        });
        let root = tempfile::tempdir().expect("a directory");
        let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
        cordial::write_run_metrics(&store).expect("the metrics are written");
        let metrics = cordial::read_run_metrics(&store);
        let value = |name: &str| {
            metrics
                .values()
                .iter()
                .find(|(key, _)| {
                    key.starts_with("execution.") && key.contains(name) && key.ends_with(".nanos")
                })
                .map(|(_, value)| *value)
        };
        let inner = value("the_inner_one").expect("the inner query is timed");
        let outer = value("the_outer_one").expect("the outer query is timed");
        assert!(inner >= 60_000_000, "{inner} ns for 60 ms of sleeping");
        assert!(
            outer < inner / 2,
            "outer {outer} ns counted the inner {inner} ns"
        );
        // It ran twice, and the second time replaced the memo of the first.
        let again = |query: &str| {
            metrics
                .values()
                .iter()
                .find(|(key, _)| {
                    key.starts_with("execution.") && key.contains(query) && key.ends_with(".again")
                })
                .map(|(_, value)| *value)
        };
        assert_eq!(again("the_inner_one"), Some(1));
        assert_eq!(again("the_outer_one"), Some(1));
        // The step that asked for the revision is told.
        assert!(
            metrics.values().iter().any(|(key, count)| key
                .ends_with("changing_the_input > new_revision")
                && *count >= 1),
            "no step is told to have started a revision: {:?}",
            metrics
                .values()
                .keys()
                .filter(|key| key.starts_with("steps."))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn how_long_each_phase_of_the_progress_display_took_is_a_number_the_record_can_add_up() {
    let subscriber =
        tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || {
        let status = cordial::LiveStatus::global();
        status.set_phase("Loading the workspace into rust-analyzer");
        std::thread::sleep(std::time::Duration::from_millis(30));
        // The display says what a phase is working on after its name: the contexts of a run are one phase.
        status.set_phase("Analysing cfg context 3 (0 queued): +feature=\"a\"");
        std::thread::sleep(std::time::Duration::from_millis(10));
        status.set_phase("Analysing cfg context 4 (1 queued): +feature=\"b\"");
        std::thread::sleep(std::time::Duration::from_millis(10));
        // What ends the run ends the phase it is in.
        status.set_phase("");
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied();
    assert!(
        value("phase_time.loading_the_workspace_into_rust_analyzer.elapsed_ms").is_some_and(|ms| ms >= 30),
        "{:?}",
        metrics.values().keys().collect::<Vec<_>>()
    );
    assert_eq!(value("phase_time.analysing_cfg_context.events"), Some(2));
    assert!(value("phase_time.analysing_cfg_context.elapsed_ms").is_some_and(|ms| ms >= 20));
    assert_eq!(value("phase_time.before_the_first_phase.events"), Some(1), "what came before the first phase is named");
}

/// What a run needed again of the scaffolding it let go of is kept in the store with its metrics, and the next run, which keeps its
/// metrics in the same place, starts from it: its first pressure has something to choose by.
#[test]
fn what_a_run_needed_again_of_what_it_let_go_of_is_kept_for_the_next_run() {
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    std::fs::create_dir_all(store.root()).expect("a store");
    std::fs::write(store.root().join("eviction_demand.json"), r#"{"HirFileId::ast_id_map_": 97}"#).expect("a file");

    cordial::keep_run_metrics_at(&store);
    {
        let mut demand = cordial::EvictionDemand::global().lock().expect("the ledger");
        assert_eq!(demand.needed_again("HirFileId::ast_id_map_", 0), Some(97), "the last run's figure stands before this run lets go");
        demand.let_go("EditionedFileId::parse_", 10, 0);
    }
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let kept: std::collections::HashMap<String, u64> =
        serde_json::from_slice(&std::fs::read(store.root().join("eviction_demand.json")).expect("the file")).expect("json");
    assert_eq!(kept.get("HirFileId::ast_id_map_"), Some(&97), "what this run did not let go of keeps what was known");
    assert_eq!(kept.get("EditionedFileId::parse_"), Some(&0), "and what it did, and did not need again, is said");
}

/// The cold run's `analysing ra_ap_hir_def` took 26.1 s, which is the projection of one target, and the regions of a run are named by
/// their label alone, so the projections of every target were one number. An outermost region is also kept under the target it was for.
#[test]
fn the_first_two_levels_of_regions_are_kept_for_each_target_they_were_for_and_a_deeper_one_is_not() {
    let subscriber =
        tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || {
        for target in ["cordial", "ra_ap_hir_def"] {
            let _scope = cordial::Segment::scope(target);
            let _projection = cordial::Segment::begin("projection");
            let _inside = cordial::Segment::begin("evidence");
            let _deeper = cordial::Segment::begin("prime");
        }
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let names: Vec<&String> = metrics.values().keys().filter(|name| name.starts_with("target_region.")).collect();
    assert!(
        names.iter().any(|name| name.starts_with("target_region.ra_ap_hir_def_projection_evidence.")),
        "a region of the second level is its own number for each target, which is where a target's time is told apart: {names:?}"
    );
    assert!(
        names.iter().any(|name| name.starts_with("target_region.ra_ap_hir_def_projection.")),
        "the projection for each target is its own number: {names:?}"
    );
    assert!(names.iter().any(|name| name.starts_with("target_region.cordial_projection.")), "{names:?}");
    assert!(!names.iter().any(|name| name.contains("prime")), "a region below the second level is not kept for the target: {names:?}");
}

/// The incremental run rebuilt about 492,000 values of three kinds of query in three stages, and the record could not say how many in which: what a region
/// ran was text, the last event's, six queries long, and counted from a map that is emptied when a phase of the display ends.
#[test]
fn what_a_region_ran_is_kept_by_query_and_survives_the_end_of_a_phase() {
    use cordial::{LiveLayer, LiveStatus, Segment, live_filter};
    let subscriber = tracing_subscriber::registry()
        .with(LiveLayer.with_filter(live_filter()))
        .with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || {
        let _region = Segment::begin("rebuilding");
        for _ in 0..3 {
            tracing::info!(target: "salsa::function::execute", "reparse_expansion_(Id(1))");
        }
        // A phase of the display ends in the middle of the region.
        LiveStatus::global().set_phase("one");
        LiveStatus::global().set_phase("two");
        tracing::info!(target: "salsa::function::execute", "reparse_expansion_(Id(2))");
        tracing::info!(target: "salsa::function::execute", "another_query(Id(3))");
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied();
    assert_eq!(value("segment_executed.rebuilding_reparse_expansion.executions"), Some(4), "{:?}", metrics.values().keys().collect::<Vec<_>>());
    assert_eq!(value("segment_executed.rebuilding_another_query.executions"), Some(1));
    assert_eq!(value("executed.reparse_expansion.executions"), Some(4), "the run's own totals, by query");
}

/// A phase says how much processor time it used as well as how long it took: a phase that was busy on a core and one that waited are different
/// things to work on, and the clock alone does not tell them apart (60,009 functions in 129 s is 8 cores busy or one).
#[test]
fn a_phase_says_how_much_processor_time_it_used_beside_how_long_it_took() {
    let subscriber = tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || {
        let status = cordial::LiveStatus::global();
        status.set_phase("Burning a core");
        // Busy until the process has used the processor for it, and not for as long on the clock: a machine doing other things gives a thread
        // less than all of its time, and the clock alone would end the loop having used little.
        let (started, used) = (std::time::Instant::now(), cordial::cpu_ms_of_process().unwrap_or(0));
        let mut sum = 0_u64;
        while cordial::cpu_ms_of_process().unwrap_or(0) < used + 200 && started.elapsed() < std::time::Duration::from_secs(20) {
            for _ in 0..10_000 {
                sum = sum.wrapping_add(std::hint::black_box(sum) ^ 0x9e37);
            }
        }
        std::hint::black_box(sum);
        status.set_phase("Waiting");
        std::thread::sleep(std::time::Duration::from_millis(250));
        status.set_phase("");
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied();
    let burning = value("phase_time.burning_a_core.cpu_ms").expect("the busy phase says its processor time");
    let waiting = value("phase_time.waiting.cpu_ms").expect("and the waiting one");
    assert!(burning >= 150, "a phase that kept a core busy for 250 ms used {burning} ms of processor time");
    assert!(waiting <= 100, "a phase that slept for 250 ms used {waiting} ms of processor time");
}

#[test]
fn a_level_is_kept_as_the_highest_or_lowest_of_the_events_that_said_it_and_a_time_spent_is_added_up() {
    let subscriber = tracing_subscriber::registry().with(MetricsLayer.with_filter(metrics_filter()));
    tracing::subscriber::with_default(subscriber, || {
        // The same milestone said by three passes: the time since the process began, the memory it held, and what the machine had left.
        for (elapsed_ms, resident_kib, available_kib) in [(1_000_u64, 4_000_u64, 900_u64), (3_000, 6_000, 500), (2_000, 5_000, 700)] {
            tracing::debug!(target: "cordial::milestones", phase = "leaf functions done", resident_kib, peak_kib = resident_kib + 1, available_kib, elapsed_ms, "memory");
        }
        // The time a phase took is an amount: two phases of one name took the sum of them.
        for elapsed_ms in [10_u64, 32] {
            tracing::info!(target: "cordial::phase_time", phase = "Analysing cfg context 1", elapsed_ms, cpu_ms = elapsed_ms * 2, "a phase of the run ended");
        }
    });
    let root = tempfile::tempdir().expect("a directory");
    let store = StoreLayout::from_root(root.path().to_path_buf(), "specimen".to_owned());
    cordial::write_run_metrics(&store).expect("the metrics are written");
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied();
    assert_eq!(value("milestones.leaf_functions_done.events"), Some(3), "not vacuous: three events were said");
    assert_eq!(value("milestones.leaf_functions_done.elapsed_ms"), Some(3_000), "the time since the process began is the last, not the sum of them");
    assert_eq!(value("milestones.leaf_functions_done.resident_kib"), Some(6_000), "the memory is the most it held");
    assert_eq!(value("milestones.leaf_functions_done.peak_kib"), Some(6_001));
    assert_eq!(value("milestones.leaf_functions_done.available_kib"), Some(500), "what was left is the least it was");
    assert_eq!(value("phase_time.analysing_cfg_context.elapsed_ms"), Some(42), "the time spent in two phases of one name is the sum");
    assert_eq!(value("phase_time.analysing_cfg_context.cpu_ms"), Some(84));
}
