//! Native contributions and narrow folds, separate from scalar semantic facts.

use std::sync::Arc;

use salsa::Accumulator;
use tracing::instrument;

use super::{FunctionKey, SemanticDatabase, function_evidence, persisted_evidence};
use crate::loader::database::item_key::ItemKey;
use crate::{
    CordialError, CordialResult, SemanticCoverage, SemanticGap, SemanticGapReason, SemanticItemId,
};

/// Coverage belongs to native producer executions, independently of scalar facts.
#[salsa::accumulator(persist)]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct CoverageGap(SemanticGap);

/// A failed native read retains its source. Separate failures must not compare
/// equal and let a failed fold backdate over another failure.
#[derive(Debug, Clone)]
struct CoverageReadError(Arc<salsa::AccumulatorReadError>);

impl PartialEq for CoverageReadError {
    #[instrument(level = "trace", skip(self, other))]
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CoverageReadError {}

impl From<salsa::AccumulatorReadError> for CoverageReadError {
    #[instrument(level = "trace", skip(source))]
    fn from(source: salsa::AccumulatorReadError) -> Self {
        Self(Arc::new(source))
    }
}

/// Contribute a producer's gap from inside its active query.
#[instrument(level = "trace", skip(db))]
pub(super) fn gap(db: &dyn SemanticDatabase, function: SemanticItemId, reason: SemanticGapReason) {
    emit(db, SemanticGap::new(function, reason));
}

/// Replay a portable store contribution from inside the persisted query.
#[instrument(level = "trace", skip(db, contribution))]
pub(super) fn emit(db: &dyn SemanticDatabase, contribution: SemanticGap) {
    CoverageGap(contribution).accumulate(db);
}

/// Materialize the folded evidence at the fallible application boundary.
#[instrument(level = "trace", skip(db, key), err(level = "warn"))]
pub(super) fn persisted(
    db: &dyn SemanticDatabase,
    key: ItemKey<'_>,
) -> CordialResult<SemanticCoverage> {
    persisted_fold(db, key)
        .as_ref()
        .cloned()
        .map_err(|error| CordialError::from(error.0.clone()))
}

/// The native read is untracked; this narrow fold caches the read within a
/// revision and backdates an unchanged inventory. Keep callers outside persisted
/// file queries: saving would flatten this nonpersisted fold's dependencies.
#[salsa::tracked(returns(ref))]
#[instrument(level = "trace", skip(db, key))]
fn persisted_fold(
    db: &dyn SemanticDatabase,
    key: ItemKey<'_>,
) -> Result<SemanticCoverage, CoverageReadError> {
    let gaps = persisted_evidence::try_accumulated::<CoverageGap>(db, key)?;
    Ok(SemanticCoverage::from_gaps(
        gaps.into_iter().map(|gap| gap.0.clone()).collect(),
    ))
}

/// Generated functions may need process-local keys; they use the same evidence contract.
#[instrument(level = "trace", skip(db, key), err(level = "warn"))]
pub(super) fn local(
    db: &dyn SemanticDatabase,
    key: FunctionKey<'_>,
) -> CordialResult<SemanticCoverage> {
    local_fold(db, key)
        .as_ref()
        .cloned()
        .map_err(|error| CordialError::from(error.0.clone()))
}

#[salsa::tracked(returns(ref))]
#[instrument(level = "trace", skip(db, key))]
fn local_fold(
    db: &dyn SemanticDatabase,
    key: FunctionKey<'_>,
) -> Result<SemanticCoverage, CoverageReadError> {
    let gaps = function_evidence::try_accumulated::<CoverageGap>(db, key)?;
    Ok(SemanticCoverage::from_gaps(
        gaps.into_iter().map(|gap| gap.0.clone()).collect(),
    ))
}
