//! Measure cordial on a real project: the pipeline `open` runs, cold, warm and
//! after one edit, with each stage's time read back from the gate ledger.

use super::{
    PerfEnvironment, PerfIdentity, PerfState, PerfSubject, RunRecord, RunRecordBuilder, Spread,
    StageTiming,
};
use crate::{CordialError, CordialResult, GateLedger, StoreLayout, project_slug_from_path};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;
use tracing::instrument;

/// One workflow: which cordial to run, how often, and what to edit for the
/// incremental state.
#[derive(Debug, Clone, derive_getters::Getters, derive_builder::Builder)]
#[builder(build_fn(error = "crate::error::CordialError"), setter(into))]
pub struct WorkflowRequest {
    /// The workflow's name, which becomes part of the record's subject.
    name: String,
    /// The cordial executable to run against the project.
    program: PathBuf,
    /// Runs per state; the median is reported.
    #[getter(copy)]
    repeat: u32,
    /// A file the incremental state edits (one public constant added, restored after).
    #[builder(default)]
    edit: Option<PathBuf>,
    /// Measure only the cold state, without warm runs or source edits.
    #[builder(default)]
    #[getter(copy)]
    cold_only: bool,
    /// Explicit child stop limit in bytes; zero disables it.
    #[builder(default)]
    #[getter(copy)]
    memory_limit: Option<u64>,
    /// Explicit child pressure target in bytes; zero disables it with a zero limit.
    #[builder(default)]
    #[getter(copy)]
    memory_target: Option<u64>,
}

/// What one run of the pipeline left behind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StageSample {
    stages: BTreeMap<String, u64>,
    counters: BTreeMap<String, u64>,
    /// What the run said about itself, as numbers, and the text of it that cannot be added up.
    metrics: crate::RunMetrics,
}

impl StageSample {
    /// Read the stages and counters of the ledger's last run, plus the wall time
    /// of the process that produced it. Counters are exact for a given tree:
    /// the number of hooks each stage ran and their invocations.
    ///
    /// `fresh` says the command rewrote the ledger. When it did not, the ledger
    /// holds an earlier run's timings, which are not this run's: only the process
    /// time is kept, and `pipeline_ran` is 0 so the difference is visible.
    #[instrument(level = "debug", skip(ledger))]
    #[hotpath::measure]
    pub fn from_ledger(
        ledger: &GateLedger,
        metrics: crate::RunMetrics,
        process_nanos: u64,
        fresh: bool,
    ) -> Self {
        let mut stages = BTreeMap::from([("process".to_owned(), process_nanos)]);
        let mut counters = BTreeMap::from([("pipeline_ran".to_owned(), u64::from(fresh))]);
        if !fresh {
            return Self {
                stages,
                counters,
                metrics: crate::RunMetrics::default(),
            };
        }
        for timing in ledger.last_run_timings() {
            let nanos = u64::try_from(*timing.elapsed_nanos()).unwrap_or(u64::MAX);
            stages.insert(format!("{}/{}", timing.stage(), timing.id()), nanos);
            *counters
                .entry(format!("hooks.{}", timing.stage()))
                .or_default() += 1;
            *counters.entry("invocations".to_owned()).or_default() += timing.invocations();
        }
        stages.extend(stages_of_metrics(&metrics, process_nanos));
        Self {
            stages,
            counters,
            metrics,
        }
    }
}

/// The stages a run's own events say, which the hook ledger does not: how long each phase of the progress display took
/// (`progress/<phase>`, from `cordial::phase_time`, the phases one after the other), and each region of the run
/// (`segment/<label>`, from `cordial::segment`, nested in one another, so they do not add up; `target/<target>_<label>` for the outermost
/// ones of each target, from `cordial::target_region`). What the phases do not
/// account for is a stage of its own, `accounting/unattributed`, so that a record whose time cannot be explained says so
/// and does not leave it to be read as a gap in a table.
fn stages_of_metrics(metrics: &crate::RunMetrics, process_nanos: u64) -> BTreeMap<String, u64> {
    let mut stages = BTreeMap::new();
    let mut in_phases = 0_u64;
    for (name, value) in metrics.values() {
        if let Some(phase) = name
            .strip_prefix("phase_time.")
            .and_then(|rest| rest.strip_suffix(".elapsed_ms"))
        {
            let nanos = value.saturating_mul(1_000_000);
            in_phases = in_phases.saturating_add(nanos);
            stages.insert(format!("progress/{phase}"), nanos);
        } else if let Some(label) = name
            .strip_prefix("segment.")
            .and_then(|rest| rest.strip_suffix(".micros"))
        {
            stages.insert(format!("segment/{label}"), value.saturating_mul(1_000));
        } else if let Some(label) = name
            .strip_prefix("target_region.")
            .and_then(|rest| rest.strip_suffix(".micros"))
        {
            stages.insert(format!("target/{label}"), value.saturating_mul(1_000));
        }
    }
    if in_phases > 0 {
        stages.insert(
            "accounting/unattributed".to_owned(),
            process_nanos.saturating_sub(in_phases),
        );
    }
    stages
}

/// The `ERROR` events a child's log holds, as the lines that say them: a run that logs one has not gone as it should
/// whatever its exit status says, and a measurement of it is a measurement of something else.
fn error_events(log: &str) -> Vec<String> {
    log.lines()
        .map(strip_escapes)
        .filter(|line| line.split_whitespace().any(|word| word == "ERROR"))
        .collect()
}

/// `line` without the colour escapes a log written to a file still has.
fn strip_escapes(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for skipped in chars.by_ref() {
                if skipped.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain
}

/// Fold repeated samples into one timing per stage, and take the counters of
/// the last sample (they are the same on every repeat of an unchanged tree).
#[instrument(level = "debug", skip(samples))]
#[hotpath::measure]
pub fn fold(
    samples: &[StageSample],
) -> (Vec<StageTiming>, BTreeMap<String, u64>, crate::RunMetrics) {
    let mut by_stage: BTreeMap<&String, Vec<u64>> = BTreeMap::new();
    for sample in samples {
        for (name, nanos) in &sample.stages {
            by_stage.entry(name).or_default().push(*nanos);
        }
    }
    let stages = by_stage
        .into_iter()
        .filter_map(|(name, nanos)| {
            Some(StageTiming::new(
                name.clone(),
                Spread::from_samples(&nanos)?,
            ))
        })
        .collect();
    let counters = samples
        .last()
        .map(|sample| sample.counters.clone())
        .unwrap_or_default();
    let metrics = samples
        .last()
        .map(|sample| sample.metrics.clone())
        .unwrap_or_default();
    (stages, counters, metrics)
}

/// The command that runs the whole pipeline in each state. `open` builds a
/// fresh list from an empty store; once a list exists it reuses it while the
/// tree looks unchanged, so the later states use `submit`, which always checks
/// the tree.
#[derive(Debug, Clone, Copy)]
enum Step {
    Open,
    Submit,
}

impl Step {
    #[instrument(level = "trace", skip(self))]
    fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Open => &["open"],
            Self::Submit => &["submit", "--tier", "build"],
        }
    }
}

/// Memory evidence collected independently of disposable workflow state.
struct WorkflowCapture {
    root: PathBuf,
    memory: Vec<super::MemoryCapture>,
}

/// Run one attempt and import its capture even when spawn or execution fails.
#[instrument(level = "debug", skip(request, captures), err(level = "warn"))]
#[hotpath::measure]
fn run_once(
    request: &WorkflowRequest,
    root: &Path,
    work_home: &Path,
    step: Step,
    state: &str,
    repeat: u32,
    captures: &mut WorkflowCapture,
) -> CordialResult<StageSample> {
    let ledger_path = work_home
        .join(project_slug_from_path(root))
        .join("ledger.json");
    let before = std::fs::read(&ledger_path).ok();
    let started = Instant::now();
    let profile = crate::profiling::workflow_child(
        &captures.root,
        crate::profiling::Identity {
            role: "workflow_child".to_owned(),
            boundary: "process_entry".to_owned(),
            state: Some(state.to_owned()),
            repeat: Some(u64::from(repeat)),
            ..crate::profiling::Identity::default()
        },
    )?;
    // What the child says at `ERROR` is kept, run by run, beside the profiles: a run that logs an error is not measured as if it
    // had gone well, and the log says why.
    let log_path = captures.root.join("logs").join(format!("{state}-{repeat}.log"));
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let log = std::fs::File::create(&log_path)?;
    let mut command = Command::new(request.program());
    command
        .arg("--project")
        .arg(root)
        .arg("--store-home")
        .arg(work_home)
        .args(step.arguments())
        .env("CORDIAL_NO_PROGRESS", "1")
        .stdin(Stdio::null())
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::from(log));
    if let Some(limit) = request.memory_limit() {
        command.arg("--memory-limit").arg(limit.to_string());
    }
    if let Some(target) = request.memory_target() {
        command.arg("--memory-target").arg(target.to_string());
    }
    let (name, value) = profile.environment()?;
    command.env(name, value);
    let observed = (|| -> CordialResult<std::process::ExitStatus> {
        let spawned = command.spawn();
        if let Err(error) = &spawned {
            profile.observe(None, None, Some(error.to_string()))?;
        }
        let mut child = spawned?;
        profile.observe(Some(child.id()), None, None)?;
        let waited = child.wait();
        profile.observe(
            None,
            waited.as_ref().ok().map(|status| status.code()),
            waited.as_ref().err().map(ToString::to_string),
        )?;
        Ok(waited?)
    })();
    captures.memory.extend(super::memory::read_child_memory(
        profile.root(),
        profile.id(),
    )?);
    let status = observed?;
    let process = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let errors = error_events(&String::from_utf8_lossy(&std::fs::read(&log_path).unwrap_or_default()));
    let said: String = errors.iter().take(3).map(|line| format!("\n  {}", line.trim())).collect();
    if !status.success() {
        return Err(CordialError::perf(
            root.to_path_buf(),
            format!(
                "`cordial {}` exited with {:?}; {} ERROR event(s) in {}{said}",
                step.arguments().join(" "),
                status.code(),
                errors.len(),
                log_path.display()
            ),
        ));
    }
    if !errors.is_empty() {
        return Err(CordialError::perf(
            root.to_path_buf(),
            format!(
                "`cordial {}` exited cleanly but logged {} ERROR event(s), in {}{said}",
                step.arguments().join(" "),
                errors.len(),
                log_path.display()
            ),
        ));
    }
    let layout = StoreLayout::from_root(
        work_home.join(project_slug_from_path(root)),
        project_slug_from_path(root),
    );
    let fresh = std::fs::read(&ledger_path).ok() != before;
    Ok(StageSample::from_ledger(
        &GateLedger::read(&layout)?,
        crate::run_metrics::read(&layout),
        process,
        fresh,
    ))
}

/// Edit `file`, run `submit`, and put the file back whatever happened.
#[instrument(level = "debug", skip(request, captures), err(level = "warn"))]
#[hotpath::measure]
fn edited_run(
    request: &WorkflowRequest,
    root: &Path,
    work_home: &Path,
    file: &Path,
    round: u32,
    captures: &mut WorkflowCapture,
) -> CordialResult<StageSample> {
    let path = root.join(file);
    let original = edit_file(&path, round)?;
    let sample = run_once(
        request,
        root,
        work_home,
        Step::Submit,
        "incremental",
        round,
        captures,
    );
    std::fs::write(&path, original)?;
    sample
}

/// Append a public constant to `file` and return the original bytes to restore. A comment would change no token of the
/// file, and a run that finds none changed serves what it stored and analyses nothing; a constant nothing reads changes the
/// file's item tree and what is read of the crate, and needs nothing else to change.
#[instrument(level = "debug", skip(file), err(level = "warn"))]
#[hotpath::measure]
fn edit_file(file: &Path, round: u32) -> CordialResult<Vec<u8>> {
    let original = std::fs::read(file)?;
    let mut edited = original.clone();
    edited.extend_from_slice(format!("\npub const CORDIAL_PERF_EDIT: u32 = {round};\n").as_bytes());
    std::fs::write(file, edited)?;
    Ok(original)
}

/// Measure the workflow: for each repeat, a cold `open` on an empty store, a warm
/// `submit` straight after, and (when an edit file is named) an incremental run after
/// one edit. Returns one record per state. The edited file is always restored.
#[instrument(level = "debug", skip(root, work_home), err(level = "warn"))]
#[hotpath::measure]
pub fn measure_workflow(
    root: &Path,
    work_home: &Path,
    request: &WorkflowRequest,
) -> CordialResult<Vec<RunRecord>> {
    let (records, failure) = measure_workflow_partial(root, work_home, request);
    failure.map_or(Ok(records), Err)
}

/// [`measure_workflow`], keeping what it measured when a run fails: the records of the states that
/// finished, and the failure, if there was one.
#[instrument(level = "debug", skip(root, work_home))]
#[hotpath::measure]
pub fn measure_workflow_partial(
    root: &Path,
    work_home: &Path,
    request: &WorkflowRequest,
) -> (Vec<RunRecord>, Option<CordialError>) {
    let (cold, warm, incremental, memory, failure) = run_states(root, work_home, request);
    match records_of(root, request, cold, warm, incremental, memory) {
        Ok(records) => (records, failure),
        Err(error) => (Vec::new(), failure.or(Some(error))),
    }
}

/// The samples of each state, and the failure that ended the runs, if one did. What finished
/// before a failure is kept: a workflow whose last state fails has still measured the first two.
type States = (
    Vec<StageSample>,
    Vec<StageSample>,
    Vec<StageSample>,
    Vec<super::MemoryCapture>,
    Option<CordialError>,
);

/// Run each state for each repeat, and stop at the first run that fails.
#[instrument(level = "debug", skip_all)]
#[hotpath::measure]
fn run_states(root: &Path, work_home: &Path, request: &WorkflowRequest) -> States {
    let (mut cold, mut warm, mut incremental) = (Vec::new(), Vec::new(), Vec::new());
    let mut captures = WorkflowCapture {
        // The derived name always differs from the disposable project slug,
        // including projects named "perf" or "profiles".
        root: work_home.join(format!(".{}-profiles", project_slug_from_path(root))),
        memory: Vec::new(),
    };
    let mut run = || -> CordialResult<()> {
        let slug_dir = work_home.join(project_slug_from_path(root));
        for round in 1..=request.repeat().max(1) {
            if slug_dir.exists() {
                std::fs::remove_dir_all(&slug_dir)?;
            }
            cold.push(run_once(
                request,
                root,
                work_home,
                Step::Open,
                "cold",
                round,
                &mut captures,
            )?);
            if request.cold_only() {
                continue;
            }
            warm.push(run_once(
                request,
                root,
                work_home,
                Step::Submit,
                "warm",
                round,
                &mut captures,
            )?);
            if let Some(file) = request.edit() {
                incremental.push(edited_run(
                    request,
                    root,
                    work_home,
                    file,
                    round,
                    &mut captures,
                )?);
            }
        }
        Ok(())
    };
    let failure = run().err();
    (cold, warm, incremental, captures.memory, failure)
}

/// One record for each state that has samples.
#[instrument(level = "debug", skip_all, err(level = "warn"))]
#[hotpath::measure]
fn records_of(
    root: &Path,
    request: &WorkflowRequest,
    cold: Vec<StageSample>,
    warm: Vec<StageSample>,
    incremental: Vec<StageSample>,
    mut memory: Vec<super::MemoryCapture>,
) -> CordialResult<Vec<RunRecord>> {
    let identity = PerfIdentity::capture(root)?;
    let environment = PerfEnvironment::capture(root);
    let name = request.name().clone();
    let mut records = Vec::new();
    for (state, samples) in [
        (PerfState::Cold, cold),
        (PerfState::Warm, warm),
        (PerfState::Incremental, incremental),
    ] {
        let state_name = state.to_string();
        let (state_memory, remaining): (Vec<_>, Vec<_>) = memory.into_iter().partition(|item| {
            item.capture
                .expected
                .as_ref()
                .and_then(|identity| identity.state.as_deref())
                == Some(state_name.as_str())
        });
        memory = remaining;
        if samples.is_empty() && state_memory.is_empty() {
            continue;
        }
        let (stages, counters, metrics) = fold(&samples);
        let mut notes = metrics.notes().clone();
        notes.insert(
            "workflow.program".into(),
            request.program().display().to_string(),
        );
        for (name, value) in [
            ("memory.limit_bytes", request.memory_limit()),
            ("memory.target_bytes", request.memory_target()),
        ] {
            if let Some(value) = value {
                notes.insert(name.into(), value.to_string());
            }
        }
        records.push(
            RunRecordBuilder::default()
                .identity(identity.clone())
                .environment(environment.clone())
                .subject(PerfSubject::workflow(name.clone()))
                .state(Some(state))
                .stages(stages)
                .memory(state_memory)
                .counters(counters)
                .values(metrics.values().clone())
                .notes(notes)
                .build()?,
        );
    }
    Ok(records)
}
