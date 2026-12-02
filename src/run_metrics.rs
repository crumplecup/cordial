//! What a run says about itself, as numbers, kept for the performance record.
//!
//! The events that say how a run went (queries executed and verified per phase, what the audit
//! found, what fell back to rust-analyzer, how much of the saved state was read and how fast, what
//! flattening the saved memos reached) carry their numbers as fields. This layer adds those fields
//! up as the events happen, whatever `RUST_LOG` says, and the run writes them next to its ledger, so
//! that `cordial perf workflow` can put them in the record it makes. Nothing is measured twice: a
//! number here is a field of an event a person reading the log sees too.
//!
//! A name is the event's target, then what it says it is about (the `ingredient`, `phase`, `step`,
//! `part` or `what` field, if it has one), then the field. Numbers are summed, and the number of
//! events is `events`, except for the numbers that are a level and not an amount (see [`Combine`]): the time since the process began, the memory it holds,
//! what the machine has left. Those are kept as the highest (the least, for what is left) of the events that said them. Text fields that are worth reading but cannot be added up (which kinds of
//! query reached the most, why a fingerprint was volatile) are kept as notes, the last one seen.

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use tracing::instrument;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::{Context, Layer};

use crate::{CordialResult, StoreLayout};

/// The environment variable that asks a run for the queries Salsa executed, by the step of cordial
/// that asked: it turns on cordial's own spans, which costs what a profile does.
pub const QUERY_STEPS_VARIABLE: &str = "CORDIAL_QUERY_STEPS";

/// The environment variable that asks a run for what the Salsa database holds, by query and struct,
/// at the points where it grows. It walks every memo each time, so it is for a measurement.
pub const FOOTPRINT_VARIABLE: &str = "CORDIAL_FOOTPRINT";

/// How many of the steps of cordial that ran a query are kept with it, from the innermost out: enough
/// that the step of the run that asked (a projection, the priming) is among them when the query is
/// run by a helper of a helper.
const CHAIN: usize = 8;

/// The most step and query pairs a run keeps in its metrics, the most executed first.
const STEPS_KEPT: usize = 400;

/// Where a run's metrics are written, in its store.
const FILE: &str = "metrics.json";

/// The most names a run keeps, so that a field with many values cannot grow the file without end. A workspace with
/// hundreds of library crates says a dozen numbers about each one's definition map (3,800 names for cordial's), and
/// the regions of the run, which say where its time went, are said after them.
const LIMIT: usize = 20_000;

/// How many queries the record says the whole run executed.
const RAN_TOTALS: usize = 60;

/// The fields that say what an event is about, in the order they are looked for.
const QUALIFIERS: &[&str] = &[
    "ingredient",
    "phase",
    "step",
    "part",
    "what",
    "krate",
    "label",
];

/// The text fields kept as notes.
const NOTES: &[&str] = &[
    "breadth",
    "reads_themselves",
    "kinds",
    "top",
    "reasons",
    "stage",
    "phase",
    "built_units",
];

/// What a run said about itself.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, derive_getters::Getters)]
pub struct RunMetrics {
    /// Each number, summed over the events that carried it.
    #[serde(default)]
    values: BTreeMap<String, u64>,
    /// Text that cannot be added up, the last of each.
    #[serde(default)]
    notes: BTreeMap<String, String>,
    /// What each cfg context cost and did, one row for each, in the order they were analysed. Not counted by name, so that no limit on how many names a run
    /// keeps (and no other event's names) can leave a context out.
    #[serde(default)]
    contexts: Vec<ContextRow>,
}

/// What one cfg context cost and did.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, derive_getters::Getters)]
pub struct ContextRow {
    /// Its place in the order they were analysed, from 1.
    pub(crate) index: u64,
    /// The context, as its atoms are written.
    pub(crate) context: String,
    /// How many files it reaches by an atom it changes, how many are read whatever a context changes, how many files there are, and whether it reads every file.
    pub(crate) reached_files: u64,
    pub(crate) files_read_always: u64,
    pub(crate) files: u64,
    pub(crate) everything: bool,
    /// Of the files it reaches, how many it read, and how many it was given a reading of by an earlier context; how many different readings of files are kept after it.
    pub(crate) files_read: u64,
    pub(crate) files_given: u64,
    pub(crate) readings_kept: u64,
    /// Of the files whose observability it needed, how many it read and how many were in the inventory already.
    pub(crate) observability_read: u64,
    pub(crate) observability_given: u64,
    /// What it ran, found out of date and verified, in queries, memos and edges.
    pub(crate) executed: u64,
    pub(crate) stale_memos: u64,
    pub(crate) verified_memos: u64,
    pub(crate) verified_edges: u64,
    /// Where its time went, in milliseconds.
    pub(crate) entered_ms: u64,
    pub(crate) harvested_ms: u64,
    pub(crate) observability_ms: u64,
    pub(crate) finished_ms: u64,
}

/// Say what one context cost and did.
pub fn record_context(row: ContextRow) {
    if let Ok(mut current) = CURRENT.lock() {
        current.contexts.push(row);
    }
}

static CURRENT: LazyLock<Mutex<RunMetrics>> = LazyLock::new(|| Mutex::new(RunMetrics::default()));

/// Queries executed, by the step of cordial that asked and the query: `step > query`.
static STEPS: LazyLock<Mutex<BTreeMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

/// Where the run's metrics go, for a run that has to be ended where it is.
static KEPT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Remember where `store`'s metrics go, so that a run stopped from outside its own flow (the
/// memory limit) can still say what it had done: that is when the numbers matter most.
#[instrument(level = "debug", skip(store))]
pub fn keep_at(store: &StoreLayout) {
    let _ = KEPT.set(store.root().join(FILE));
    // What the run before needed again of what it let go of stands for what this run has not yet let go of.
    if let Ok(mut demand) = crate::EvictionDemand::global().lock() {
        demand.remember(crate::EvictionDemand::read_history(&store.root().join(DEMAND_FILE)));
    }
}

/// Where what a run needed again of what it let go of is kept, beside the run's metrics.
const DEMAND_FILE: &str = "eviction_demand.json";

/// Keep what this run needed again of what it let go of, for the next run to start from.
fn keep_demand(root: &std::path::Path) {
    if let Ok(demand) = crate::EvictionDemand::global().lock() {
        let _ = demand.write_history(&root.join(DEMAND_FILE), |kind| {
            crate::LiveStatus::global().executed_in_run(kind)
        });
    }
}

/// Write what the run has said where [`keep_at`] said, with why it was ended and what it was
/// doing. Nothing happens for a run that kept no place, and nothing can fail: the run is ending.
#[instrument(level = "debug")]
pub fn write_ended(why: &str, during: &str) {
    let Some(path) = KEPT.get() else {
        return;
    };
    let mut metrics = snapshot();
    metrics.values.insert(format!("run.ended.{}", slug(why)), 1);
    metrics
        .notes
        .insert("run.ended.during".to_owned(), during.to_owned());
    if let Ok(bytes) = serde_json::to_vec_pretty(&metrics) {
        let _ = std::fs::write(path, bytes);
    }
    if let Some(root) = path.parent() {
        keep_demand(root);
    }
}

/// What the run has said, with what the process knows of itself.
fn snapshot() -> RunMetrics {
    let mut metrics = CURRENT
        .lock()
        .map(|current| current.clone())
        .unwrap_or_default();
    metrics.values.insert(
        "run.queries_executed".to_owned(),
        crate::LiveStatus::global().executed(),
    );
    if let Ok(steps) = STEPS.lock() {
        let mut most: Vec<_> = steps.iter().collect();
        most.sort_by_key(|(name, count)| (std::cmp::Reverse(**count), (*name).clone()));
        for (name, count) in most.into_iter().take(STEPS_KEPT) {
            metrics.values.insert(format!("steps.{name}"), *count);
        }
    }
    // What the run executed, by query, the most first: the totals the regions' own counts add up to.
    for (query, executions) in crate::LiveStatus::global().ran_since(&std::collections::HashMap::new(), RAN_TOTALS) {
        metrics.values.insert(format!("executed.{}.executions", slug(&query)), executions);
    }
    if let Some(memory) = crate::process_memory::sample() {
        metrics.values.insert(
            "run.peak_memory.bytes".to_owned(),
            memory.peak_kib().saturating_mul(1024),
        );
    }
    metrics
}

/// The events [`MetricsLayer`] reads, and the level it reads them at.
#[instrument(level = "trace")]
pub fn metrics_filter() -> Targets {
    metrics_filter_with(std::env::var_os(QUERY_STEPS_VARIABLE).is_some())
}

/// [`metrics_filter`], with or without the queries Salsa executed by the step that asked.
#[instrument(level = "trace")]
pub fn metrics_filter_with(steps: bool) -> Targets {
    let targets = Targets::new()
        .with_target("cordial::phase_queries", tracing::Level::INFO)
        .with_target("cordial::phase_time", tracing::Level::INFO)
        .with_target("cordial::segment", tracing::Level::INFO)
        .with_target("cordial::milestones", tracing::Level::DEBUG)
        .with_target("cordial::budget", tracing::Level::INFO)
        .with_target("cordial::semantic::contexts", tracing::Level::INFO)
        .with_target("cordial::semantic::leaves", tracing::Level::INFO)
        .with_target("cordial::definition_maps", tracing::Level::INFO)
        .with_target("cordial::audit", tracing::Level::INFO)
        .with_target("cordial::eviction", tracing::Level::INFO)
        .with_target("salsa::eviction", tracing::Level::DEBUG)
        .with_target("cordial::semantic::fallback", tracing::Level::INFO)
        .with_target("cordial::cache", tracing::Level::DEBUG)
        .with_target("cordial::target_region", tracing::Level::INFO)
        .with_target("cordial::segment_verified", tracing::Level::INFO)
        .with_target("cordial::segment_executed", tracing::Level::INFO)
        .with_target("cordial::stale", tracing::Level::INFO)
        .with_target("cordial::context_cost", tracing::Level::INFO)
        .with_target("cordial::certify_left", tracing::Level::INFO)
        .with_target("cordial::load", tracing::Level::INFO)
        .with_target("cordial::semantic::relevance", tracing::Level::INFO)
        .with_target("cordial::certify_certified", tracing::Level::INFO)
        .with_target("cordial::def_map", tracing::Level::INFO)
        .with_target("salsa::persistence", tracing::Level::DEBUG)
        .with_target("salsa::database", tracing::Level::DEBUG)
        .with_target("salsa::state_size", tracing::Level::DEBUG)
        .with_target("cordial::footprint", tracing::Level::DEBUG)
        .with_target("cordial::prime", tracing::Level::DEBUG);
    if steps {
        // Salsa's execution events, and cordial's spans to say which step ran them.
        targets
            .with_target("salsa::function::execute", tracing::Level::INFO)
            .with_target("salsa::execution", tracing::Level::INFO)
            .with_target("cordial", tracing::Level::DEBUG)
    } else {
        targets
    }
}

/// Adds up the numeric fields of the events [`metrics_filter`] lets through.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetricsLayer;

#[derive(Default)]
struct Fields {
    numbers: Vec<(&'static str, u64)>,
    qualifier: Option<String>,
    notes: Vec<(&'static str, String)>,
}

impl Fields {
    fn text(&mut self, field: &tracing::field::Field, value: String) {
        let name = field.name();
        if self.qualifier.is_none() && QUALIFIERS.contains(&name) {
            self.qualifier = Some(slug(&value));
        } else if let Some(note) = NOTES.iter().find(|note| **note == name) {
            self.notes.push((note, value));
        }
    }
}

impl tracing::field::Visit for Fields {
    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.numbers.push((field.name(), value));
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        if let Ok(value) = u64::try_from(value) {
            self.numbers.push((field.name(), value));
        }
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.numbers.push((field.name(), u64::from(value)));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.text(field, value.to_owned());
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() != "message" {
            self.text(field, format!("{value:?}").trim_matches('"').to_owned());
        }
    }
}

/// `text` as a name: lower case words joined with `_`, digits dropped, so that "Analysing cfg
/// context 7" and "Analysing cfg context 8" are one thing.
fn slug(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

/// The name of an event's target as it is in a metric: without the crate it is in.
fn prefix(target: &str) -> String {
    target
        .strip_prefix("cordial::")
        .or_else(|| target.strip_prefix("salsa::"))
        .unwrap_or(target)
        .replace("::", ".")
}

impl<S> Layer<S> for MetricsLayer
where
    S: tracing::Subscriber + for<'lookup> tracing_subscriber::registry::LookupSpan<'lookup>,
{
    fn on_event(&self, event: &tracing::Event<'_>, context: Context<'_, S>) {
        if event.metadata().target() == "salsa::function::execute" {
            count_step(event, &context);
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        let mut name = prefix(event.metadata().target());
        if let Some(qualifier) = fields.qualifier.filter(|qualifier| !qualifier.is_empty()) {
            name = format!("{name}.{qualifier}");
        }
        let Ok(mut current) = CURRENT.lock() else {
            return;
        };
        for (field, value) in fields.numbers {
            let how = combine_for(name.split('.').next().unwrap_or_default(), field);
            add(&mut current, format!("{name}.{field}"), value, how);
        }
        add(&mut current, format!("{name}.events"), 1, Combine::Sum);
        for (field, text) in fields.notes {
            if current.notes.len() < LIMIT || current.notes.contains_key(&format!("{name}.{field}"))
            {
                current.notes.insert(format!("{name}.{field}"), text);
            }
        }
    }
}

/// Count a query Salsa executed against the innermost span of cordial's own that it runs under.
fn count_step<S>(event: &tracing::Event<'_>, context: &Context<'_, S>)
where
    S: tracing::Subscriber + for<'lookup> tracing_subscriber::registry::LookupSpan<'lookup>,
{
    struct Message(String);
    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }
    let mut message = Message(String::new());
    event.record(&mut message);
    let query = message
        .0
        .split('(')
        .next()
        .unwrap_or_default()
        .trim_matches('"');
    // The steps of cordial that ran it, the innermost first and the outermost last: the innermost
    // is often a helper (one that walks a syntax tree), and the one that asked is further out.
    let chain: Vec<&str> = context
        .event_scope(event)
        .map(|scope| {
            scope
                .into_iter()
                .filter(|span| span.metadata().target().starts_with("cordial"))
                .map(|span| span.name())
                .take(CHAIN)
                .collect()
        })
        .unwrap_or_default();
    let step = if chain.is_empty() {
        "outside cordial".to_owned()
    } else {
        chain.join(" < ")
    };
    if let Ok(mut steps) = STEPS.lock() {
        *steps.entry(format!("{step} > {query}")).or_default() += 1;
    }
}

/// How the numbers of an event name are put together over the events that carried them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combine {
    /// An amount of something (queries, memos, microseconds spent): the sum of the events.
    Sum,
    /// A level that only rises (the time since the process began, the memory it holds): the highest of the events.
    Highest,
    /// A level that falls as it is used (what the machine has left): the lowest of the events.
    Lowest,
}

/// How a field of an event with this name is combined. The time since the process began is a level in a milestone and a time spent in every other event (a phase
/// that took so long), which adds up; memory is a level wherever it is said.
fn combine_for(prefix: &str, field: &str) -> Combine {
    match field {
        "resident_kib" | "peak_kib" => Combine::Highest,
        "available_kib" => Combine::Lowest,
        "elapsed_ms" if prefix == "milestones" => Combine::Highest,
        _ => Combine::Sum,
    }
}

fn add(current: &mut RunMetrics, name: String, value: u64, how: Combine) {
    if current.values.len() >= LIMIT && !current.values.contains_key(&name) {
        return;
    }
    match how {
        Combine::Sum => {
            let total = current.values.entry(name).or_default();
            *total = total.saturating_add(value);
        }
        Combine::Highest => {
            let level = current.values.entry(name).or_default();
            *level = (*level).max(value);
        }
        Combine::Lowest => {
            let level = current.values.entry(name).or_insert(value);
            *level = (*level).min(value);
        }
    }
}

/// Write what the run has said, with what the process knows of itself, to the store.
#[instrument(level = "debug", skip(store), err(level = "warn"))]
#[hotpath::measure]
pub fn write(store: &StoreLayout) -> CordialResult<()> {
    let metrics = snapshot();
    std::fs::create_dir_all(store.root())?;
    std::fs::write(
        store.root().join(FILE),
        serde_json::to_vec_pretty(&metrics)?,
    )?;
    keep_demand(store.root());
    Ok(())
}

/// What the run that wrote `store`'s metrics said, or nothing when it wrote none.
#[instrument(level = "debug", skip(store))]
#[hotpath::measure]
pub fn read(store: &StoreLayout) -> RunMetrics {
    std::fs::read(store.root().join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
