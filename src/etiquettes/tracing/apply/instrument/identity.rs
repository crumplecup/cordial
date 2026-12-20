//! Instrument identity coverage for one recipe in a snapshot-bound apply file.

use crate::ir::SourceAttribute;

use super::{ApplyRecipeRecord, InstrumentRecipe};

/// Every attribute's instrument identity is known, with at most one instrument.
///
/// This borrows its owner; it cannot authorize another recipe or be restored
/// from serialized coverage. It proves neither argument support nor call-graph
/// completeness. The edit still checks located syntax and policy.
pub(super) struct ResolvedRecipe<'a> {
    record: &'a ApplyRecipeRecord,
    instrument: Option<&'a SourceAttribute>,
}

impl<'a> ResolvedRecipe<'a> {
    #[tracing::instrument(level = "trace", skip(record))]
    pub(super) fn resolve(record: &'a ApplyRecipeRecord) -> Option<Self> {
        let mut instrument = None;
        for attribute in record.attributes() {
            if attribute.instrument_unresolved() {
                return None;
            }
            if attribute.instrument() && instrument.replace(attribute).is_some() {
                return None;
            }
        }
        Some(Self { record, instrument })
    }

    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn recipe(&self) -> &'a InstrumentRecipe {
        self.record.recipe()
    }

    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn instrument(&self) -> Option<&'a SourceAttribute> {
        self.instrument
    }
}
