//! What a long run is doing, read from the events it already emits.
//!
//! Salsa logs every query it executes. Counting those, and keeping the name of the latest,
//! says whether a phase that shows no other change is working and on what; the process's
//! resident memory and the time since the run began complete the picture. The CLI shows the
//! line beside whatever the phase is called, so a run of minutes is never a silent one.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use tracing::instrument;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// Where Salsa reports each query it executes.
const EXECUTION_TARGET: &str = "salsa::function::execute";

/// The latest query's name is kept once in this many executions: it is a hint, and a
/// lock per event would cost more than the count it sits beside.
const NAME_EVERY: u64 = 256;

/// How many queries a phase's report names.
const PHASE_TOP: usize = 12;

/// Counts of a run so far.
#[derive(Debug)]
pub struct LiveStatus {
    started: Instant,
    executed: AtomicU64,
    latest: Mutex<String>,
    phase: Mutex<String>,
    /// When the current phase began.
    phase_began: Mutex<Instant>,
    /// The processor time the process had used when the current phase began, in milliseconds.
    phase_cpu_began: Mutex<u64>,
    /// The queries executed since the phase began, by name.
    in_phase: Mutex<std::collections::HashMap<String, u64>>,
    /// The queries executed since the run began, by name: what a run that let go of values asks for again is told by.
    in_run: Mutex<std::collections::HashMap<String, u64>>,
    /// The memos deep-verified and the dependencies checked, as of the last phase's end.
    verified: Mutex<(u64, u64)>,
    /// The restored sets verified, checked and walked, as of the last phase's end.
    sets: Mutex<(u64, u64, u64)>,
}

impl LiveStatus {
    /// The process-wide status. The run's clock starts at the first call, which the
    /// subscriber's installation makes the start of the run.
    #[instrument(level = "trace")]
    pub fn global() -> &'static Self {
        static STATUS: OnceLock<LiveStatus> = OnceLock::new();
        STATUS.get_or_init(|| Self {
            started: Instant::now(),
            executed: AtomicU64::new(0),
            latest: Mutex::new(String::new()),
            phase: Mutex::new(String::new()),
            phase_began: Mutex::new(Instant::now()),
            phase_cpu_began: Mutex::new(crate::process_memory::cpu_ms().unwrap_or(0)),
            in_phase: Mutex::new(std::collections::HashMap::new()),
            in_run: Mutex::new(std::collections::HashMap::new()),
            verified: Mutex::new((0, 0)),
            sets: Mutex::new((0, 0, 0)),
        })
    }

    /// Say what the run is doing now, in the words of its progress display.
    #[instrument(level = "trace", skip(self, phase))]
    pub fn set_phase(&self, phase: &str) {
        let Ok(mut current) = self.phase.lock() else {
            return;
        };
        if *current == phase {
            return;
        }
        let ended = std::mem::replace(&mut *current, phase.to_owned());
        drop(current);
        let began = self
            .phase_began
            .lock()
            .map_or_else(|_| Instant::now(), |mut began| std::mem::replace(&mut *began, Instant::now()));
        let cpu_now = crate::process_memory::cpu_ms().unwrap_or(0);
        let cpu = self
            .phase_cpu_began
            .lock()
            .map_or(0, |mut began| cpu_now.saturating_sub(std::mem::replace(&mut *began, cpu_now)));
        Self::report_time(&ended, began.elapsed(), cpu);
        self.report_phase(&ended);
    }

    /// Say how long the phase that ended took, as an event whose number a run's metrics add up by the phase's name. The
    /// progress display words a phase with what it is working on ("Analysing cfg context 3 (0 queued): +feature=..."), so
    /// the name is what comes before the first `(` or `:`, and the contexts of a run are one phase. What came before the
    /// first phase is named, so that the phases and what is left add up to the run.
    #[instrument(level = "trace")]
    fn report_time(ended: &str, elapsed: std::time::Duration, cpu_ms: u64) {
        let name = ended.split(['(', ':']).next().unwrap_or_default().trim();
        let name = if name.is_empty() { "Before the first phase" } else { name };
        tracing::info!(
            target: "cordial::phase_time",
            phase = name,
            elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            // The processor time of all the threads in it: the time and the cores it used are what it can be compared by.
            cpu_ms,
            "a phase of the run ended"
        );
    }

    /// Say which queries the phase that ended executed, most first: where a run's time went,
    /// by the name of the work and not only its count.
    #[instrument(level = "trace", skip(self))]
    fn report_phase(&self, ended: &str) {
        let Ok(mut names) = self.in_phase.lock() else {
            return;
        };
        let mut counts: Vec<(String, u64)> = names.drain().collect();
        drop(names);
        // Memos re-validated in the phase: time spent that no executed query accounts for.
        let now = salsa::deep_verifications();
        let (memos, edges) = self
            .verified
            .lock()
            .map(|mut before| {
                let spent = (now.0 - before.0, now.1 - before.1);
                *before = now;
                spent
            })
            .unwrap_or_default();
        let now_sets = salsa::set_verifications();
        let (set_refs, set_checks, set_members) = self
            .sets
            .lock()
            .map(|mut before| {
                let spent = (
                    now_sets.0 - before.0,
                    now_sets.1 - before.1,
                    now_sets.2 - before.2,
                );
                *before = now_sets;
                spent
            })
            .unwrap_or_default();
        if counts.is_empty() && memos == 0 && set_refs == 0 {
            return;
        }
        counts.sort_by_key(|(name, count)| (std::cmp::Reverse(*count), name.clone()));
        let queries: u64 = counts.iter().map(|(_, count)| count).sum();
        let top = counts
            .iter()
            .take(PHASE_TOP)
            .map(|(name, count)| format!("{name}={count}"))
            .collect::<Vec<_>>()
            .join(" ");
        let memory = crate::process_memory::sample();
        tracing::info!(
            target: "cordial::phase_queries",
            phase = ended,
            resident_kib = memory.map_or(0, |memory| memory.resident_kib()),
            peak_kib = memory.map_or(0, |memory| memory.peak_kib()),
            queries,
            kinds = counts.len(),
            verified = memos,
            edges_checked = edges,
            set_refs,
            set_checks,
            set_members,
            top = %top,
            "queries executed in the phase"
        );
    }

    /// How many times each query has executed in the current phase, to compare with a later
    /// reading by [`Self::top_since`].
    #[instrument(level = "trace", skip(self))]
    pub fn counts(&self) -> std::collections::HashMap<String, u64> {
        self.in_phase
            .lock()
            .map(|names| names.clone())
            .unwrap_or_default()
    }

    /// How many times each query has been executed since the run began: not emptied by the end of a phase, as [`Self::counts`] is.
    #[instrument(level = "trace", skip(self))]
    pub fn run_counts(&self) -> std::collections::HashMap<String, u64> {
        self.in_run.lock().map(|names| names.clone()).unwrap_or_default()
    }

    /// The queries executed since `before` (from [`Self::run_counts`]) was read, most first, at most `limit` of them, with how many times.
    #[instrument(level = "trace", skip(self, before))]
    pub fn ran_since(&self, before: &std::collections::HashMap<String, u64>, limit: usize) -> Vec<(String, u64)> {
        let mut ran: Vec<(String, u64)> = self
            .run_counts()
            .into_iter()
            .filter_map(|(name, count)| {
                let more = count.saturating_sub(before.get(&name).copied().unwrap_or(0));
                (more > 0).then_some((name, more))
            })
            .collect();
        ran.sort_by_key(|(name, count)| (std::cmp::Reverse(*count), name.clone()));
        ran.truncate(limit);
        ran
    }

    /// The queries executed since `before` was read, most first, at most `limit` of them, as
    /// `name=count` text: what a step that should have run nothing, or little, actually ran.
    #[instrument(level = "trace", skip(self, before))]
    pub fn top_since(
        &self,
        before: &std::collections::HashMap<String, u64>,
        limit: usize,
    ) -> String {
        let mut ran: Vec<(String, u64)> = self
            .counts()
            .into_iter()
            .filter_map(|(name, count)| {
                let more = count.saturating_sub(before.get(&name).copied().unwrap_or(0));
                (more > 0).then_some((name, more))
            })
            .collect();
        ran.sort_by_key(|(name, count)| (std::cmp::Reverse(*count), name.clone()));
        ran.iter()
            .take(limit)
            .map(|(name, count)| format!("{name}={count}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Milliseconds since the run began.
    #[instrument(level = "trace", skip(self))]
    pub fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// How many times the query `name` has executed in the current phase: a difference of two
    /// readings says how often it ran between them, which Salsa's total count does not.
    #[instrument(level = "trace", skip(self))]
    pub fn executed_of(&self, name: &str) -> u64 {
        self.in_phase
            .lock()
            .ok()
            .and_then(|names| names.get(name).copied())
            .unwrap_or(0)
    }

    /// How many times the query `name` has been executed since the run began.
    #[instrument(level = "trace", skip(self))]
    pub fn executed_in_run(&self, name: &str) -> u64 {
        self.in_run
            .lock()
            .ok()
            .and_then(|names| names.get(name).copied())
            .unwrap_or(0)
    }

    /// What the run was last said to be doing.
    #[instrument(level = "trace", skip(self))]
    pub fn phase(&self) -> String {
        self.phase
            .lock()
            .map(|phase| phase.clone())
            .unwrap_or_default()
    }

    /// Salsa queries executed so far.
    #[instrument(level = "trace", skip(self))]
    pub fn executed(&self) -> u64 {
        self.executed.load(Ordering::Relaxed)
    }

    /// One line: time, queries executed and the latest one's name, memory now and at peak.
    #[instrument(level = "trace", skip(self))]
    #[hotpath::measure(impl_type = "LiveStatus")]
    pub fn line(&self) -> String {
        let mut line = clock(self.started.elapsed().as_secs());
        let executed = self.executed();
        if executed > 0 {
            let _ = write!(line, " · {} queries", count(executed));
            if let Ok(latest) = self.latest.lock()
                && !latest.is_empty()
            {
                let _ = write!(line, " (latest {latest})");
            }
        }
        if let Some(memory) = crate::process_memory::sample() {
            let _ = write!(
                line,
                " · {} (peak {})",
                gibibytes(memory.resident_kib()),
                gibibytes(memory.peak_kib())
            );
        }
        line
    }

    #[instrument(level = "trace", skip(self, message))]
    fn executing(&self, message: &str) {
        let before = self.executed.fetch_add(1, Ordering::Relaxed);
        if let Some(name) = message.split('(').next()
            && let Ok(mut names) = self.in_phase.lock()
        {
            *names.entry(name.to_owned()).or_default() += 1;
        }
        if let Some(name) = message.split('(').next()
            && let Ok(mut names) = self.in_run.lock()
        {
            *names.entry(name.to_owned()).or_default() += 1;
        }
        if before.is_multiple_of(NAME_EVERY)
            && let Some(name) = message.split('(').next()
            && let Ok(mut latest) = self.latest.lock()
        {
            name.clone_into(&mut latest);
        }
    }
}

/// Counts Salsa's query executions into [`LiveStatus::global`].
///
/// Install it with a filter that lets only Salsa's execution events through (see
/// [`live_filter`]), so every other event costs it nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct LiveLayer;

impl<S: tracing::Subscriber> Layer<S> for LiveLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() != EXECUTION_TARGET {
            return;
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        LiveStatus::global().executing(&message.0);
    }
}

/// The filter to give [`LiveLayer`]: Salsa's execution events and nothing else.
#[instrument(level = "trace")]
pub fn live_filter() -> tracing_subscriber::filter::Targets {
    tracing_subscriber::filter::Targets::new().with_target(EXECUTION_TARGET, tracing::Level::INFO)
}

struct Message(String);

impl tracing::field::Visit for Message {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

fn clock(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m{:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h{:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

#[expect(clippy::cast_precision_loss, reason = "a display figure")]
fn count(number: u64) -> String {
    match number {
        0..10_000 => number.to_string(),
        10_000..1_000_000 => format!("{}k", number / 1000),
        _ => format!("{:.1}M", number as f64 / 1e6),
    }
}

#[expect(clippy::cast_precision_loss, reason = "a display figure")]
fn gibibytes(kibibytes: u64) -> String {
    format!("{:.1} GB", kibibytes as f64 / (1024.0 * 1024.0))
}
