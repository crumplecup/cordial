//! The digest that names a run's cached results, for tests of what changes it.

use std::path::Path;
use tracing::instrument;

/// The digest of the inputs of a run on `project_root`, hashing its files as a run does, with the
/// digests of files kept in `digests` between calls.
///
/// # Errors
///
/// When the project's packages cannot be listed.
#[instrument(level = "debug", err(level = "warn"))]
#[hotpath::measure]
pub fn run_cache_digest(
    project_root: &Path,
    digests: Option<&Path>,
) -> crate::CordialResult<String> {
    crate::run_cache::gather(&crate::run_cache::KeyRequest::new(
        project_root,
        String::new(),
        digests.map(Path::to_path_buf),
    ))
    .map(|inputs| inputs.digest())
}

/// The digest that names the cached results of the crate `crate_name` of the project on `project_root`: what its
/// analysis can depend on, and not the files of the crates it cannot see.
///
/// # Errors
///
/// When the project's packages cannot be listed.
#[instrument(level = "debug", err(level = "warn"))]
#[hotpath::measure]
pub fn run_cache_digest_of_crate(
    project_root: &Path,
    crate_name: &str,
) -> crate::CordialResult<String> {
    crate::run_cache::gather(&crate::run_cache::KeyRequest::new(
        project_root,
        String::new(),
        None,
    ))
    .map(|inputs| inputs.within(crate_name).digest())
}

/// How many modules' data this process has decoded from what a saved state held: what a restored run did not need is not
/// counted.
#[must_use]
pub fn module_data_decoded() -> u64 {
    ra_ap_hir_def::nameres::module_data_decoded()
}
