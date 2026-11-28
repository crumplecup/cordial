//! The state a test starts from.

use std::path::Path;
use tracing::instrument;

/// A saved state kept in `dir` that starts from the shared base, as a project in the store does, so that the first run of
/// a test restores the sysroot and does not build it. The base is made once for the store, by whichever test wants it
/// first, and every other test restores it.
///
/// A test that holds the state this returns holds that the base was used: when it cannot be made, or the environment
/// turns it off, this is an error and not a state that loads cold, so that a hit that was meant to be proved is not one
/// that was quietly missed.
///
/// # Errors
///
/// When the base is off or could not be made.
#[instrument(level = "debug", err(level = "warn"))]
#[hotpath::measure]
pub fn state_with_base(dir: &Path) -> crate::CordialResult<crate::SavedState> {
    let sysroot = crate::SysrootCache::from_home(crate::default_store_home());
    match crate::ensure_base(&sysroot) {
        Some(base) => Ok(crate::SavedState::at(dir).with_base(base)),
        None => Err(crate::CordialError::perf(
            sysroot.root().clone(),
            format!(
                "the base state is off ({}=off) or could not be made: a test that starts from it cannot",
                crate::BASE_VARIABLE
            ),
        )),
    }
}
