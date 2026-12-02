//! The collectors that read only a file's tree run on every file before the steps that merge their
//! results, so the steps never parse a file for them.
//!
//! The steps used to sweep the files one collector at a time, each asking for its collector's
//! result. With the trees bounded, each sweep parsed again what the last had dropped. They now find
//! the results ready (one extraction per file, run in chunks by the priming), so what a step asks of
//! a file's tree is read from a memo. The metrics that tell the step a query ran for say it.

mod support {
    pub mod checks;
    pub mod large_files;
}

use cordial::{
    CfgPlanning, CrateTarget, MetricsLayer, SemanticCargoOptions, SourceDatabase,
    StoreLayout,
};
use miette::{IntoDiagnostic, Result};
use support::checks::Checks;
use support::large_files::{crate_of_large_files, sources_of};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;

const FILES: usize = 160;

/// What the metrics say of the parses of a file in one projection.
struct Parses {
    /// All of them.
    all: u64,
    /// Those that ran for the extraction of the collectors.
    by_extraction: u64,
    /// Those that ran when a collector's query asked for it, and not the priming.
    in_a_query: u64,
    /// Those that ran for a step of the projection, by the step.
    by_step: std::collections::BTreeMap<String, u64>,
    /// The metrics they were read from.
    said: Vec<String>,
    /// The metrics that name the per-file query of the CLI layout: it ran.
    layout: Vec<String>,
}

/// A projection of the crate with eviction on, and what the metrics say of the parses of a file:
/// all of them, those that ran for the extraction, and those that did when a collector's query asked
/// for it (the chain then has no `evaluate` in it: when the priming runs it, a worker's `evaluate` is
/// above the extraction).
fn parses(skip_priming: bool) -> Result<Parses> {
    parses_of(skip_priming, false)
}

/// The same, of a crate that has a `main.rs` too, so that the step that reads the CLI layout reads
/// every file of the library (it reads nothing of a crate that has no entry point).
fn parses_of(skip_priming: bool, with_entry: bool) -> Result<Parses> {
    cordial::init_tracing();
    let root = crate_of_large_files("onepass", FILES, 1500)?;
    if with_entry {
        std::fs::write(root.path().join("src/main.rs"), "fn main() {}\n").into_diagnostic()?;
    }
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let subscriber = tracing_subscriber::registry()
        .with(MetricsLayer.with_filter(cordial::metrics_filter_with(true)));
    let _subscriber = tracing::subscriber::set_default(subscriber);
    // Evicting between the chunks of the priming bounds the trees held, as a run short of memory does.
    let options = SemanticCargoOptions::default()
        .with_cfg_planning(CfgPlanning::Explicit)
        .with_evicts_between_chunks(true)
        .with_skip_file_scan_priming(skip_priming);
    let mut session =
        SourceDatabase::load_saved(root.path(), &options, Some(saved)).into_diagnostic()?;
    session
        .project(
            &CrateTarget::new("onepass", root.path()),
            &sources_of(root.path()),
        )
        .into_diagnostic()?;

    let store = tempfile::tempdir().into_diagnostic()?;
    let layout = StoreLayout::from_root(store.path().to_path_buf(), "onepass".to_owned());
    cordial::write_run_metrics(&layout).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&layout);
    let counted = |wanted: &dyn Fn(&str) -> bool| -> u64 {
        metrics
            .values()
            .iter()
            .filter(|(key, _)| {
                key.starts_with("steps.") && key.ends_with("> EditionedFileId::parse_")
            })
            .filter(|(key, _)| wanted(key))
            .map(|(_, count)| *count)
            .sum()
    };
    let all: Vec<String> = metrics
        .values()
        .iter()
        .filter(|(key, _)| key.starts_with("steps.") && key.ends_with("EditionedFileId::parse_"))
        .map(|(key, count)| format!("{key}={count}"))
        .collect();
    // The step of the run that asked for each parse that ran for one of cordial's steps: the
    // innermost span of a projection that is not the frame they all run in.
    const FRAME: [&str; 6] = [
        "project",
        "project_selection",
        "project_attached",
        "project_after_ordinary",
        "project_contexts",
        "project_declarations",
    ];
    let mut by_step: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    for (key, count) in metrics.values() {
        let Some(chain) = key
            .strip_prefix("steps.")
            .and_then(|rest| rest.strip_suffix("> EditionedFileId::parse_"))
        else {
            continue;
        };
        let step = chain
            .split(" < ")
            .map(str::trim)
            .find(|span| span.starts_with("project_") && !FRAME.contains(span));
        if let Some(step) = step {
            *by_step.entry(step.to_owned()).or_default() += count;
        }
    }
    let layout = metrics
        .values()
        .iter()
        .filter(|(key, _)| key.contains("cli_layout_file"))
        .map(|(key, count)| format!("{key}={count}"))
        .collect();
    Ok(Parses {
        layout,
        all: counted(&|_| true),
        by_extraction: counted(&|key| key.contains("extract_file")),
        // A collector's query is the extraction of a file, or the tree of a file that a collector reads itself (the visibility's): the chain then has no `evaluate`.
        in_a_query: counted(&|key| (key.contains("extract_file <") || key.contains("file_tree <")) && !key.contains("evaluate")),
        by_step,
        said: all,
    })
}

/// With the pass, the steps find what the collectors found: no parse runs for one inside a step. The crate has a
/// `main.rs` too, so that the step that reads the CLI layout (which reads nothing of a crate with no entry point)
/// reads every file of the library, and its per-file query is a saved query like the others.
#[test]
fn the_steps_never_parse_a_file_for_the_collectors_that_read_only_its_tree() -> Result<()> {
    let Parses {
        all,
        by_extraction,
        in_a_query: in_a_step,
        by_step,
        said,
        layout,
    } = parses_of(false, true)?;
    let mut checks = Checks::default();
    // That the metrics see the parses at all, or a zero below says nothing.
    checks.check("the metrics see the parses of every file", all >= u64::try_from(FILES).unwrap_or(0), || {
        format!("{all} parses seen, of {FILES} files: {said:#?}")
    });
    checks.check("the CLI layout's per-file query ran", !layout.is_empty(), || {
        format!("this crate does not reach it: {said:#?}")
    });
    checks.check("no parse ran for a collector's query", in_a_step == 0, || {
        format!("{in_a_step} parses ran for one ({by_extraction} for the extraction in all)\n{said:#?}")
    });
    // No step of the projection parses a file for the collectors the pass covers. If one starts to, it is named.
    checks.check("no step of the projection parses a file", by_step.is_empty(), || format!("{by_step:?}\n{said:#?}"));
    checks.finish()
}

/// Without the pass, the first step that asks computes it, and parses: the check above can fail.
#[test]
fn without_the_pass_the_first_step_that_asks_parses() -> Result<()> {
    let Parses {
        in_a_query: in_a_step,
        said,
        ..
    } = parses(true)?;
    assert!(
        in_a_step > 0,
        "no parse ran for a collector's query either way\n{said:#?}"
    );
    Ok(())
}
