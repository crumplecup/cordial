//! A saved state that starts from the shared base, as a project in the store does, so that a test's first run restores the
//! sysroot instead of building it.
//!
//! The base is made once for the store, by whichever test wants it first, and every other test restores it: building the
//! toolchain's definition maps and expanding what they hold is most of what a small project's first run costs.

use cordial::{SavedState, SysrootCache, default_store_home, ensure_base};
use std::path::Path;

/// A state kept in `dir`, started from the base of the default store when it has none of its own.
pub fn state_with_the_shared_base(dir: &Path) -> SavedState {
    let state = SavedState::at(dir);
    match ensure_base(&SysrootCache::from_home(default_store_home())) {
        Some(base) => state.with_base(base),
        None => state,
    }
}
