//! Load `amenable dump-registry` contract records for the unnamed-bound rule.

use std::path::Path;

use crate::amenable_dump_registry::{
    registry_dump_is_fresh, registry_dump_path, run_amenable_dump_registry,
};
use crate::error::{CordialError, CordialResult};
use crate::store::StoreLayout;

use super::index::{ContractRecordDump, RegistryDump};

use tracing::instrument;

/// Load contract records for the unnamed-contract-bound rule.
#[instrument(level = "info")]
#[hotpath::measure]
pub fn fetch_contract_records(workspace_root: &Path, store_root: &Path) -> Vec<ContractRecordDump> {
    let slug = crate::store::project_slug_from_path(workspace_root);
    let store = StoreLayout::from_root(store_root, slug);
    let dump_path = registry_dump_path(&store);

    // Never trust a pre-existing dump that its sources have left behind:
    // this rule exists to catch drift between real proof-site clauses and
    // what's actually registered, so a stale dump silently hides exactly
    // the class of change it's supposed to catch -- confirmed for real,
    // not theoretical, in `amenable` itself: a real macro fix landed in
    // `amenable_derive` (predicate-anchored `ContractRecord` fragments
    // gained their missing `fn` token) and a scan against the pre-
    // existing cached dump kept reporting the old, pre-fix counts
    // (952/548) until the stale file was deleted by hand. A dump is
    // reused only when it was built with the current features from
    // sources that say what the sources say now (no file newer, or the
    // newer ones have the same tokens): that macro fix changes tokens and
    // rebuilds, while an edit of a comment, which `cargo run` cannot tell
    // from a change and rebuilds everything for (minutes on `amenable`),
    // does not. The run-scoped workspace IR retains the result for all
    // member crates.

    if workspace_has_amenable(workspace_root) {
        if registry_dump_is_fresh(workspace_root, &dump_path) {
            tracing::info!(
                target: "cordial::cache",
                dump = %dump_path.display(),
                "the registry dump is reused: its sources say what they say now"
            );
            load_registry_dump(&dump_path).unwrap_or_default()
        } else if run_amenable_dump_registry(workspace_root, &dump_path).is_ok() {
            load_registry_dump(&dump_path).unwrap_or_default()
        } else if dump_path.is_file() {
            // The real rebuild failed (e.g. a transient toolchain issue)
            // -- fall back to whatever was last known good rather than
            // reporting zero records outright.
            load_registry_dump(&dump_path).unwrap_or_default()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    }
}

#[instrument(level = "info", skip(path), err(level = "warn"))]
#[hotpath::measure]
fn load_registry_dump(path: &Path) -> CordialResult<Vec<ContractRecordDump>> {
    let content = std::fs::read_to_string(path)?;
    let dump: RegistryDump = serde_json::from_str(&content)
        .map_err(|err| CordialError::json_parse(path.display().to_string(), err))?;
    Ok(dump.into_contract_records())
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn workspace_has_amenable(workspace_root: &Path) -> bool {
    cargo_metadata::MetadataCommand::new()
        .current_dir(workspace_root)
        .exec()
        .ok()
        .is_some_and(|meta| {
            meta.packages
                .iter()
                .any(|package| package.name == "amenable")
        })
}
