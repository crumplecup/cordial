//! The single source of truth for which cargo features `amenable
//! dump-registry` must be built with.
//!
//! Two independent consumers each need this list -- `framework_std`'s std/
//! ext coverage assessors, and the antipatterns `ANTIPATTERN-UNNAMED-
//! CONTRACT-BOUND-001` rule's own registry fetch -- and a hand-typed copy
//! per consumer already drifted out of sync once for real: the
//! antipatterns copy was missing `jiff`, so every `amenable_ext`/jiff
//! `ContractRecord`/`ProofRecord` registration was silently absent from
//! that rule's dump, and every correctly-named jiff contract call in
//! `amenable_kani`/`amenable_creusot`/`amenable_verus` misreported as
//! unnamed. One shared constant closes that drift risk for good.
//!
//! `std` and `amenable-ext-jiff` coverage share this one cached dump (see
//! each consumer's own `registry_dump_path`), so the list has to be a
//! superset of every active coverage plugin's needs, not just the one
//! that happens to run first -- `jiff` links `amenable_ext`'s
//! `ExtStandard<T>` registrations into the dump binary alongside
//! `creusot`/`verus`'s own `RustStdStandard<T>` witnesses. Each ext
//! target (jiff, chrono, chrono-tz) adds its own activating feature name here.
/// Cargo features `amenable dump-registry` is built with.
pub const AMENABLE_DUMP_REGISTRY_FEATURES: &str = "creusot,verus,jiff,chrono,chrono-tz";

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use tracing::instrument;
use walkdir::WalkDir;

use crate::error::{CordialError, CordialResult};
use crate::store::StoreLayout;

/// The one cached registry dump every consumer (std/ext coverage and the
/// unnamed-contract-bound rule) reads and refreshes. Two consumers once
/// kept separate paths, and the coverage copy went months stale while the
/// other was refreshed, so rows for newer registrations read `Missing`.
#[instrument(level = "debug", skip(store))]
#[hotpath::measure]
pub fn registry_dump_path(store: &StoreLayout) -> PathBuf {
    store.cache_dir().join("amenable-registry.dump.json")
}

/// Sidecar recording the feature set a dump was built with.
#[instrument(level = "debug")]
#[hotpath::measure]
fn features_sidecar(dump_path: &Path) -> PathBuf {
    dump_path.with_extension("features")
}

/// Sidecar recording the digest of the sources a dump was built from.
#[instrument(level = "debug")]
#[hotpath::measure]
fn sources_sidecar(dump_path: &Path) -> PathBuf {
    dump_path.with_extension("sources")
}

/// The workspace's Rust sources and manifests, skipping `target/` and hidden
/// directories.
#[instrument(level = "debug", skip(workspace))]
#[hotpath::measure]
fn source_entries(workspace: &Path) -> impl Iterator<Item = walkdir::DirEntry> {
    WalkDir::new(workspace)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            entry.depth() == 0 || (name != "target" && !name.starts_with('.'))
        })
        .filter_map(Result::ok)
        .filter(|entry| {
            (entry.file_type().is_file()
                && matches!(
                    entry.path().extension().and_then(|ext| ext.to_str()),
                    Some("rs" | "toml")
                ))
                || entry.file_name() == "Cargo.lock"
        })
}

/// Newest mtime among the workspace's Rust sources and manifests.
#[instrument(level = "debug", skip(workspace))]
#[hotpath::measure]
fn newest_source_mtime(workspace: &Path) -> Option<SystemTime> {
    source_entries(workspace)
        .filter_map(|entry| entry.metadata().ok()?.modified().ok())
        .max()
}

/// Add what a Rust source says to `hasher`: its tokens, without the whitespace
/// between them and without comments that are not documentation. Documentation
/// is kept, because a macro can read it; nothing else about a plain comment or
/// the layout of a file reaches what a build registers, and the dump holds
/// names, fragments and indices, not the lines they were written on.
#[instrument(level = "trace", skip(text, hasher))]
fn hash_significant_tokens(text: &str, hasher: &mut std::hash::DefaultHasher) {
    use ra_ap_syntax::{AstNode, SyntaxKind};
    use std::hash::Hash;
    let parse = ra_ap_syntax::SourceFile::parse(text, ra_ap_syntax::Edition::CURRENT);
    for token in parse
        .tree()
        .syntax()
        .descendants_with_tokens()
        .filter_map(ra_ap_syntax::NodeOrToken::into_token)
    {
        if !matches!(token.kind(), SyntaxKind::WHITESPACE | SyntaxKind::COMMENT) {
            (token.kind() as u16).hash(hasher);
            token.text().hash(hasher);
        }
    }
}

/// A digest of what the workspace's sources say: the significant tokens of every
/// Rust file, and the bytes of every manifest and lock file, by path. A source
/// that cannot be read makes the digest unknown, so that nothing is reused on it.
#[instrument(level = "debug", skip(workspace))]
#[hotpath::measure]
pub fn source_digest(workspace: &Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut paths: Vec<PathBuf> = source_entries(workspace)
        .map(walkdir::DirEntry::into_path)
        .collect();
    paths.sort();
    let mut hasher = std::hash::DefaultHasher::new();
    for path in paths {
        let bytes = std::fs::read(&path).ok()?;
        path.strip_prefix(workspace).unwrap_or(&path).hash(&mut hasher);
        if path.extension().is_some_and(|ext| ext == "rs") {
            hash_significant_tokens(&String::from_utf8_lossy(&bytes), &mut hasher);
        } else {
            bytes.hash(&mut hasher);
        }
    }
    Some(hasher.finish())
}

/// Whether the dump at `dump_path` exists, was built with the current feature
/// set, and was built from sources that say what the sources of `workspace` say
/// now: none is newer than the dump, or the ones that are newer have the tokens
/// the dump's sources had (an edit of a comment, or of the layout, rebuilds
/// nothing a dump holds).
#[instrument(level = "debug", skip(workspace))]
#[hotpath::measure]
pub fn registry_dump_is_fresh(workspace: &Path, dump_path: &Path) -> bool {
    let Ok(dump_mtime) = std::fs::metadata(dump_path).and_then(|meta| meta.modified()) else {
        return false;
    };
    let features_match = std::fs::read_to_string(features_sidecar(dump_path))
        .is_ok_and(|recorded| recorded.trim() == AMENABLE_DUMP_REGISTRY_FEATURES);
    if !features_match {
        return false;
    }
    if newest_source_mtime(workspace).is_none_or(|newest| newest <= dump_mtime) {
        return true;
    }
    let recorded = std::fs::read_to_string(sources_sidecar(dump_path))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    let same = recorded.is_some() && recorded == source_digest(workspace);
    tracing::info!(
        target: "cordial::cache",
        recorded = ?recorded,
        same,
        "a registry dump older than some source: compared by what the sources say"
    );
    same
}

/// Run `cargo run -p amenable -- dump-registry` in `workspace`, writing
/// `out_path` and recording the feature set and the digest of the sources
/// beside it.
#[instrument(level = "info", skip(workspace), err(level = "warn"))]
#[hotpath::measure]
pub fn run_amenable_dump_registry(workspace: &Path, out_path: &Path) -> CordialResult<()> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Before the build, so that a source edited while it runs is not claimed by the dump.
    let digest = source_digest(workspace);
    let started = std::time::Instant::now();

    let status = Command::new("cargo")
        .current_dir(workspace)
        .arg("run")
        .arg("-p")
        .arg("amenable")
        .arg("--features")
        .arg(AMENABLE_DUMP_REGISTRY_FEATURES)
        .arg("--")
        .arg("dump-registry")
        .arg("--out")
        .arg(out_path)
        .status()?;

    // Said as an event: a span with none says nothing, and this is minutes of a run that no query accounts for.
    tracing::info!(
        target: "cordial::cache",
        elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        success = status.success(),
        "cargo built and ran the amenable registry dump"
    );
    if !status.success() {
        return Err(CordialError::amenable_dump_registry_exited(status));
    }
    if !out_path.is_file() {
        return Err(CordialError::amenable_dump_registry_did_not_write(
            out_path.to_path_buf(),
        ));
    }
    std::fs::write(features_sidecar(out_path), AMENABLE_DUMP_REGISTRY_FEATURES)?;
    match digest {
        Some(digest) => std::fs::write(sources_sidecar(out_path), digest.to_string())?,
        // No digest to record: an earlier one belongs to an earlier dump.
        None => match std::fs::remove_file(sources_sidecar(out_path)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        },
    }
    Ok(())
}
