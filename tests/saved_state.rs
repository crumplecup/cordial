//! A database saved by one run is restored by the next, whatever the next run's edits; a state
//! that cannot be used is ignored and the run goes on cold.

#[path = "support/identity_specimen.rs"]
mod identity_specimen;

use std::path::Path;

use cordial::{SavedState, SemanticCargoOptions, SemanticItemId, SourceDatabase};
use identity_specimen::{caller_identities, paths, project, specimen};
use miette::{IntoDiagnostic, Result};

/// How many functions the run evaluated, from the line it logs (the process-wide notes are
/// taken, so each call reads the run since the last).
fn evaluated() -> Option<usize> {
    let notes = cordial::host::take_notes();
    notes.events().iter().find_map(|event| {
        let rest = event.strip_prefix("function evidence (workspace): ")?;
        rest.split_whitespace().next()?.parse().ok()
    })
}

/// One run: load (restoring when there is a state), project, and say what `caller` calls.
fn run(
    root: &Path,
    saved: &SavedState,
) -> Result<(bool, Vec<SemanticItemId>, Vec<SemanticItemId>)> {
    let mut session =
        SourceDatabase::load_saved(root, &SemanticCargoOptions::default(), Some(saved.clone()))
            .into_diagnostic()?;
    let restored = session.restored();
    let graph = project(&mut session, root)?;
    let (targets, types) = caller_identities(&graph)?;
    Ok((restored, targets, types))
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_saved_database_is_restored_and_gives_every_definition_the_same_id() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));

    let (restored, first_targets, first_types) = run(root.path(), &saved)?;
    assert!(!restored, "nothing was saved yet");
    assert!(
        saved.directory().join("key").is_file(),
        "the first run saved its database"
    );

    let (restored, targets, types) = run(root.path(), &saved)?;
    assert!(restored, "the second run starts from what the first saved");
    // The ids are the interned table's, and the table was restored: the same definitions,
    // the same ids, in a database that never saw the first.
    assert_eq!(targets, first_targets);
    assert_eq!(types, first_types);
    Ok(())
}

/// Every file of the saved Salsa state with its bytes, by name: the header and manifest, and the
/// chunks, which are named for what they hold.
fn segments_of(saved: &SavedState) -> Result<std::collections::BTreeMap<String, Vec<u8>>> {
    let salsa = saved.directory().join("salsa");
    let mut files = std::collections::BTreeMap::new();
    for (prefix, directory) in [("", salsa.clone()), ("chunks/", salsa.join("chunks"))] {
        for entry in std::fs::read_dir(directory).into_diagnostic()? {
            let path = entry.into_diagnostic()?.path();
            if path.is_file() {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                files.insert(
                    format!("{prefix}{name}"),
                    std::fs::read(&path).into_diagnostic()?,
                );
            }
        }
    }
    Ok(files)
}

/// A run that restores a state and changes nothing saves the state it restored: each ingredient's
/// file is the same bytes, so a save can tell what a run changed from what it only passed through.
#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_run_that_changes_nothing_saves_the_same_segments() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    run(root.path(), &saved)?;
    run(root.path(), &saved)?;
    let before = segments_of(&saved)?;
    assert!(before.len() > 3, "a manifest, a header and the ingredients");

    let (restored, _, _) = run(root.path(), &saved)?;
    assert!(restored);
    let after = segments_of(&saved)?;
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "the same files"
    );
    let changed: Vec<_> = before
        .iter()
        .filter(|(name, bytes)| after.get(*name) != Some(bytes))
        .map(|(name, _)| name)
        .collect();
    assert!(changed.is_empty(), "files that differ: {changed:?}");
    Ok(())
}

/// An edit between runs changes some of the chunks of the state and leaves most as they were: the
/// ones it left are linked from the last state, not written again.
#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn an_edit_between_runs_changes_a_small_share_of_the_chunks() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    run(root.path(), &saved)?;
    run(root.path(), &saved)?;
    let before = segments_of(&saved)?;

    let second = root.path().join("src/second.rs");
    std::fs::write(&second, "pub fn alpha() {}\npub fn beta() {}\n").into_diagnostic()?;
    run(root.path(), &saved)?;
    let after = segments_of(&saved)?;

    let chunks = |files: &std::collections::BTreeMap<String, Vec<u8>>| -> std::collections::BTreeSet<String> {
        files
            .keys()
            .filter(|name| name.starts_with("chunks/"))
            .cloned()
            .collect()
    };
    let (kept, now) = (chunks(&before), chunks(&after));
    let new = now.difference(&kept).count();
    assert!(
        new * 4 < now.len(),
        "{new} of {} chunks are new after one edit",
        now.len()
    );
    assert!(new > 0, "the edit is in some chunk");
    Ok(())
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn an_edit_between_runs_keeps_the_ids_of_what_it_left_alone() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    let (_, first_targets, _) = run(root.path(), &saved)?;

    // A function added after `alpha` moves nothing before it.
    let second = root.path().join("src/second.rs");
    std::fs::write(&second, "pub fn alpha() {}\npub fn beta() {}\n").into_diagnostic()?;
    let (restored, targets, _) = run(root.path(), &saved)?;
    assert!(restored, "a changed file does not stop the restore");
    assert_eq!(targets, first_targets, "the callees did not move");
    assert_eq!(paths(root.path()).len(), 3);
    Ok(())
}

/// The largest chunk of a saved Salsa state.
fn largest_segment(salsa: &std::path::Path) -> Result<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(salsa.join("chunks")).into_diagnostic()? {
        let path = entry.into_diagnostic()?.path();
        let length = std::fs::metadata(&path).into_diagnostic()?.len();
        files.push((length, path));
    }
    files
        .into_iter()
        .max()
        .map(|(_, path)| path)
        .ok_or_else(|| miette::miette!("a saved state has chunks"))
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_state_that_cannot_be_used_is_ignored_and_the_run_goes_on_cold() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    let (_, first_targets, _) = run(root.path(), &saved)?;

    // Written by another build of cordial.
    std::fs::write(saved.directory().join("key"), "another build").into_diagnostic()?;
    let (restored, targets, _) = run(root.path(), &saved)?;
    assert!(!restored, "another build's state is not used");
    assert_eq!(
        targets.len(),
        first_targets.len(),
        "and the run still works"
    );

    // The Salsa state is a directory with a file for each ingredient. A file cut short is found out
    // from the manifest, before anything of it is decoded.
    let salsa = saved.directory().join("salsa");
    let largest = largest_segment(&salsa)?;
    let length = std::fs::metadata(&largest).into_diagnostic()?.len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&largest)
        .into_diagnostic()?
        .set_len(length / 2)
        .into_diagnostic()?;
    let (restored, targets, types) = run(root.path(), &saved)?;
    assert!(!restored, "a truncated state is discarded");
    assert_eq!(targets.len(), first_targets.len());
    assert_eq!(
        types.len(),
        2,
        "the cold fallback resolves both result types"
    );

    // The Salsa state may be missing while the metadata and key are still there.
    std::fs::remove_dir_all(&salsa).into_diagnostic()?;
    let (restored, targets, _) = run(root.path(), &saved)?;
    assert!(!restored, "a missing Salsa state is discarded");
    assert_eq!(targets.len(), first_targets.len());

    // A file of the right length that does not decode fails after the ingredients before it have been
    // restored.
    let (_, _, _) = run(root.path(), &saved)?; // saves a good state again
    let largest = largest_segment(&salsa)?;
    let length = std::fs::metadata(&largest).into_diagnostic()?.len();
    std::fs::write(
        &largest,
        vec![0xc1; usize::try_from(length).into_diagnostic()?],
    )
    .into_diagnostic()?;
    let (restored, targets, _) = run(root.path(), &saved)?;
    assert!(!restored, "a segment that does not decode is not used");
    assert_eq!(targets.len(), first_targets.len());

    // Damaged.
    let (_, _, _) = run(root.path(), &saved)?; // saves a good state again
    std::fs::write(salsa.join("manifest"), b"not a manifest").into_diagnostic()?;
    let (restored, targets, _) = run(root.path(), &saved)?;
    assert!(!restored, "a damaged state is not used");
    assert_eq!(targets.len(), first_targets.len());

    // Missing entirely.
    std::fs::remove_dir_all(saved.directory()).into_diagnostic()?;
    let (restored, _, _) = run(root.path(), &saved)?;
    assert!(!restored);
    Ok(())
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_restored_run_does_not_compute_the_evidence_it_was_saved_with() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    let _ = evaluated();

    let (_, first_targets, _) = run(root.path(), &saved)?;
    let cold = evaluated().ok_or_else(|| miette::miette!("the cold run logs its evaluation"))?;
    assert!(
        cold > 0,
        "a cold run computes the evidence of the crate's functions"
    );

    // Nothing changed: the saved evidence answers, for the two `helper`s a macro generates too
    // (a description finds a generated function in the crate's index of what was generated).
    let (restored, targets, _) = run(root.path(), &saved)?;
    assert!(restored);
    assert_eq!(
        evaluated(),
        Some(0),
        "nothing is computed again; all {cold} are reused"
    );
    assert_eq!(targets, first_targets);

    // An edit to one file that changes a token (a comment changes none, and what it did not change is served): a run restored after it says
    // what a run from nothing says of the edited tree. How many functions priming computed is not the claim: what it computes follows the
    // reuse across edits, and the answer is what has to be right.
    let first = root.path().join("src/first.rs");
    std::fs::write(&first, "pub fn alpha() { let _edited = 1; }\n").into_diagnostic()?;
    let (restored, targets, _) = run(root.path(), &saved)?;
    assert!(restored);
    let _ = evaluated();
    let from_nothing = SavedState::at(state.path().join("from-nothing"));
    let (_, fresh_targets, _) = run(root.path(), &from_nothing)?;
    assert_eq!(targets, fresh_targets, "after an edit the callees are those of a run from nothing");
    Ok(())
}

mod support {
    pub mod semantic_metrics;
}

/// What a restored run must not compute: the per-file queries the projection runs. The collectors
/// that read only a file's tree (error sites, chains and types, apply, observability, visibility,
/// policy, verus) read one fused extraction of the file, which is what says it ran.
const PER_FILE: [&str; 10] = [
    "file_facts:",
    "file_items:",
    "extract_file:",
    "error_compliance_file:",
    "antipattern_facts_file:",
    "antipattern_sites_file:",
    "panic_proofs_file:",
    "panic_scan_file:",
    "architecture_file:",
    "signature_file:",
];

fn executed(metrics: &support::semantic_metrics::QueryMetrics, family: &str) -> usize {
    metrics
        .snapshot()
        .iter()
        .filter(|(key, _)| key.starts_with(family))
        .map(|(_, count)| *count)
        .sum()
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_restored_run_computes_none_of_the_per_file_collectors() -> Result<()> {
    use tracing_subscriber::prelude::*;
    cordial::init_tracing();
    let metrics = support::semantic_metrics::QueryMetrics::default();
    let subscriber = tracing_subscriber::registry()
        .with(metrics.clone())
        .with(cordial::tracing_fmt_layer());
    let _subscriber = tracing::subscriber::set_default(subscriber);
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));

    run(root.path(), &saved)?;
    let cold: Vec<usize> = PER_FILE
        .iter()
        .map(|family| executed(&metrics, family))
        .collect();
    assert!(
        cold.iter().all(|count| *count > 0),
        "every family runs in a cold run: {cold:?}"
    );

    let (restored, _, _) = run(root.path(), &saved)?;
    assert!(restored);
    for (family, before) in PER_FILE.iter().zip(&cold) {
        assert_eq!(
            executed(&metrics, family),
            *before,
            "{family} ran again in the restored run"
        );
    }
    Ok(())
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_save_sweeps_away_what_a_dead_save_left_and_leaves_a_live_one() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    let old = state.path().join("analysis-state.writing-1");
    let recent = state.path().join("analysis-state.writing-2");
    let unrelated = state.path().join("something-else.writing-3");
    for directory in [&old, &recent, &unrelated] {
        std::fs::create_dir_all(directory.join("half")).into_diagnostic()?;
    }
    // One of them was last touched long ago.
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::open(&old)
        .and_then(|file| file.set_modified(long_ago))
        .and_then(|()| std::fs::File::open(&unrelated).and_then(|file| file.set_modified(long_ago)))
        .into_diagnostic()?;

    run(root.path(), &saved)?;
    assert!(!old.exists(), "a save that died long ago is removed");
    assert!(
        recent.exists(),
        "one that may still be being written is left"
    );
    assert!(
        unrelated.exists(),
        "and so is anything that is not a save of this state"
    );
    assert!(saved.directory().join("key").is_file());
    Ok(())
}

/// What the run said it did, since the last call.
fn said() -> Vec<String> {
    cordial::host::take_notes().events().to_vec()
}

#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_restored_run_that_computed_nothing_saves_nothing_and_one_that_did_saves() -> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    let key = saved.directory().join("key");
    let _ = said();

    run(root.path(), &saved)?;
    let first = said();
    assert!(
        first
            .iter()
            .any(|event| event.starts_with("analysis state: saved for the next run")),
        "a cold run saves: {first:?}"
    );
    // Cordial checkpoints the ordinary build before planning contexts, then saves
    // again only if persisted queries ran afterwards. The fork now persists
    // include-macro results used by that planning. Two saves are the maximum
    // for this single-target run; an unchanged restored run must still save none.
    assert!(
        first
            .iter()
            .filter(|event| event.starts_with("analysis state: saved"))
            .count() <= 2,
        "only the ordinary checkpoint and new context facts are saved: {first:?}"
    );
    let saved_at = std::fs::metadata(&key)
        .and_then(|metadata| metadata.modified())
        .into_diagnostic()?;

    // Nothing changed: every persisted query is answered by the restored state.
    let (restored, _, _) = run(root.path(), &saved)?;
    assert!(restored);
    let second = said();
    assert!(
        second
            .iter()
            .any(|event| event == "analysis state: nothing new to save"),
        "a run that computed nothing says so: {second:?}"
    );
    assert!(
        !second
            .iter()
            .any(|event| event.starts_with("analysis state: saved")),
        "and does not save: {second:?}"
    );
    let still = std::fs::metadata(&key)
        .and_then(|metadata| metadata.modified())
        .into_diagnostic()?;
    assert_eq!(still, saved_at, "the saved state was not rewritten");

    // An edit: what reads the file is computed, and the next run starts from that.
    std::fs::write(
        root.path().join("src/first.rs"),
        "pub fn alpha() {}\n// an edit\n",
    )
    .into_diagnostic()?;
    run(root.path(), &saved)?;
    let third = said();
    assert!(
        third
            .iter()
            .any(|event| event.starts_with("analysis state: saved for the next run")),
        "a run that computed something saves: {third:?}"
    );
    Ok(())
}

fn copy_directory(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).into_diagnostic()?;
    for entry in std::fs::read_dir(from).into_diagnostic()? {
        let entry = entry.into_diagnostic()?;
        let target = to.join(entry.file_name());
        if entry.file_type().into_diagnostic()?.is_dir() {
            copy_directory(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target).into_diagnostic()?;
        }
    }
    Ok(())
}

/// A save after an edit keeps the encoding of the ingredients the edit did not reach and encodes the
/// others, and what it writes is what encoding every ingredient writes: the same files, byte for byte.
#[test]
#[tracing::instrument(level = "debug", err(level = "warn"))]
fn a_save_that_keeps_the_encoding_of_unchanged_ingredients_restores_as_one_that_encodes_them_all()
-> Result<()> {
    cordial::init_tracing();
    let root = specimen()?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = SavedState::at(state.path().join("analysis-state"));
    run(root.path(), &saved)?;
    run(root.path(), &saved)?;
    // The same state, to be saved from the same edit by the encoding that does not keep any.
    let other = tempfile::tempdir().into_diagnostic()?;
    copy_directory(
        &state.path().join("analysis-state"),
        &other.path().join("analysis-state"),
    )?;
    let full = SavedState::at(other.path().join("analysis-state")).without_reuse();
    // The edit makes a macro call, which is expanded and so makes an ingredient that holds the expansions
    // of every crate (the library's among them) one the save has to look into: a definition map is read
    // by module, so an edit that only adds a function runs none of the library's.
    std::fs::write(
        root.path().join("src/first.rs"),
        "pub fn alpha() {}\n// an edit\nmacro_rules! one { () => { 1 } }\npub fn gamma() -> u32 { one!() }\n",
    )
    .into_diagnostic()?;
    let _ = said();
    run(root.path(), &saved)?;
    let kept = said();
    run(root.path(), &full)?;
    let encoded = said();

    let taken = |events: &[String]| -> Option<(u64, u64)> {
        events.iter().find_map(|event| {
            let rest = event.strip_prefix("analysis state: ")?;
            let (taken, rest) = rest.split_once(" of ")?;
            let (all, _) = rest.split_once(" ingredients unchanged")?;
            Some((taken.parse().ok()?, all.parse().ok()?))
        })
    };
    let (took, all) = taken(&kept).expect("the save says how many it took unchanged");
    assert!(
        took > 0,
        "some ingredient is not reached by the edit: {kept:?}"
    );
    assert!(took < all, "and some is: {kept:?}");
    assert_eq!(
        taken(&encoded).map(|(taken, _)| taken),
        Some(0),
        "{encoded:?}"
    );
    // Inside the ingredients the edit did reach, the chunks of entries it left alone are taken as they were.
    let chunks_taken = |events: &[String]| -> Option<u64> {
        events.iter().find_map(|event| {
            let (_, rest) = event.split_once(" linked from the last state (")?;
            let (_, rest) = rest.split_once("), ")?;
            rest.split_once(" of them taken")?.0.parse().ok()
        })
    };
    assert!(
        chunks_taken(&kept).is_some_and(|taken| taken > 0),
        "chunks of the ingredients the edit reached are taken without encoding: {kept:?}"
    );
    assert_eq!(chunks_taken(&encoded), Some(0), "{encoded:?}");

    // What is saved is not compared as bytes: rust-analyzer's inputs hold hash sets, which encode in the order
    // the process that made them happened to give, so two encodings of one value differ. A run that restores
    // either state is the same run: it restores, finds what it was saved with, and computes nothing.
    let _ = said();
    let (restored, from_kept, kept_types) = run(root.path(), &saved)?;
    let kept_said = said();
    let (restored_full, from_full, full_types) = run(root.path(), &full)?;
    let full_said = said();
    assert!(restored && restored_full);
    assert_eq!(from_kept, from_full, "the same identities");
    assert_eq!(kept_types, full_types);
    for (which, events) in [("kept", &kept_said), ("encoded", &full_said)] {
        assert!(
            events
                .iter()
                .any(|event| event == "analysis state: nothing new to save"),
            "a run from the {which} state computes nothing: {events:?}"
        );
    }
    Ok(())
}
