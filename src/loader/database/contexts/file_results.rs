//! What reading a file in a context gave, kept for the contexts that change the same things of it.
//!
//! What a file says in a context depends on the atoms of the context that reach the file (see `relevance`): the gates it holds, the names that gates elsewhere define
//! and it says, the module it is the file of. Two contexts that change the same of those atoms give the same of the file, whatever else they change: a package whose
//! functions are all gated by one atom has hundreds of contexts and a few readings of each file. The first reading is made and kept; the others are written into the
//! graph from it, without a memo of the file being read.

use crate::{NodeId, SemanticContextKey, SemanticFunction, SemanticItemId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether a reading is given to the contexts that change the same of what reaches a file (`true`, the default), or every context reads every file it reaches
/// (`false`), switched for a test that reads both ways.
static REUSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Give a file's reading to the contexts that change the same of what reaches it (`true`), or read it in each (`false`).
pub fn reuse_file_readings(on: bool) {
    REUSE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// What reading one function of a file in a context gave.
#[derive(Debug)]
pub(super) struct FunctionReading {
    pub(super) node: NodeId,
    /// The definition the function is in the context.
    pub(super) id: SemanticItemId,
    /// Whether the ordinary build does not have the function.
    pub(super) new: bool,
    /// Its facts when they are not what the ordinary build said, and the definitions it calls.
    pub(super) kept: Option<(SemanticFunction, Vec<SemanticItemId>)>,
}

/// The readings of the files, by file and by what of a context reaches it.
#[derive(Debug, Default)]
pub(super) struct FileResults {
    kept: HashMap<(PathBuf, SemanticContextKey), Arc<Vec<FunctionReading>>>,
    /// The files whose observability is in the inventory already, by what of a context reaches each.
    observed: std::collections::HashSet<(PathBuf, SemanticContextKey)>,
    /// How many files' observability was merged, and how many were in the inventory already.
    pub(super) observed_new: u64,
    pub(super) observed_given: u64,
    /// How many files were read, and how many were taken from an earlier reading.
    pub(super) read: u64,
    pub(super) reused: u64,
}

impl FileResults {
    /// The reading of `path` in the contexts that change `reaching` of it, if it was made.
    pub(super) fn get(&self, path: &Path, reaching: &SemanticContextKey) -> Option<Arc<Vec<FunctionReading>>> {
        if !REUSE.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        self.kept.get(&(path.to_path_buf(), reaching.clone())).cloned()
    }

    /// Whether the observability of `path` as the contexts that change `reaching` of it say it is in the inventory already; if it is not, it is, from now.
    pub(super) fn merged_observability(&mut self, path: &Path, reaching: SemanticContextKey) -> bool {
        if !REUSE.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        let given = !self.observed.insert((path.to_path_buf(), reaching));
        if given {
            self.observed_given += 1;
        } else {
            self.observed_new += 1;
        }
        given
    }

    /// How many different readings of files are kept.
    pub(super) fn kept_readings(&self) -> u64 {
        self.kept.len() as u64
    }

    /// Keep a reading.
    pub(super) fn keep(&mut self, path: &Path, reaching: SemanticContextKey, reading: Vec<FunctionReading>) {
        self.kept.insert((path.to_path_buf(), reaching), Arc::new(reading));
    }
}
