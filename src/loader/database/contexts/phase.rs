//! Consume a context's read phase before retiring values or retaining variants.

use super::LocalCfgs;
use super::flip::FlipRun;
use crate::loader::database::SourceDatabase;
use crate::{ContextCrates, CordialResult, SemanticContextKey};

/// An applied cfg with exclusive ownership of the database transition borrow.
/// Reads and follow-up planning receive only an immutable database. A failed
/// read abandons this phase, leaving restoration to the enclosing flip session.
#[must_use]
pub(super) struct ActiveContext<'pass> {
    source: &'pass mut SourceDatabase,
    crates: ContextCrates,
    run: &'pass FlipRun,
}

/// Successful reads and planning, with their owned result held until retention.
/// There is no read API here: retirement may now release the context's values.
#[must_use]
pub(super) struct CompletedContext<'pass, R> {
    active: ActiveContext<'pass>,
    result: R,
}

impl<'pass> ActiveContext<'pass> {
    #[tracing::instrument(level = "trace", skip(source, cfgs, run))]
    pub(super) fn enter(
        source: &'pass mut SourceDatabase,
        cfgs: &LocalCfgs,
        run: &'pass FlipRun,
        context: &SemanticContextKey,
    ) -> Self {
        let crates = source.flip_context(cfgs, context);
        Self {
            source,
            crates,
            run,
        }
    }

    /// A merged request must split before harvesting if declarations conflict.
    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn conflicts(&self) -> bool {
        super::merge::declares_a_name_twice(&self.source.db, &self.crates.crate_set())
    }

    /// Discard a conflicting merge without capturing a completed variant.
    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn discard(self) {
        self.source.finish_context("split cfg context");
    }

    /// Compare the current maps with the ordinary build when the cfg pass
    /// requested an audit. Leaf harvesting does not need this extra walk.
    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn audit(&self) {
        if let Some(modules) = self.run.modules() {
            self.source.audit_flip(modules, self.crates.context());
        }
    }

    /// Finish every consumer while this cfg is active. The result cannot borrow
    /// the database or crate view lent to the callback.
    #[tracing::instrument(level = "trace", skip(self, job), err(level = "warn"))]
    pub(super) fn read<R>(
        self,
        job: impl FnOnce(&SourceDatabase, &ContextCrates) -> CordialResult<R>,
    ) -> CordialResult<CompletedContext<'pass, R>> {
        // Cover planning as well as nested semantic reads with native
        // cancellation tracking. A swallowed cancellation cannot certify the
        // context as completed.
        let result = salsa::with_session(&self.source.db, |_| job(self.source, &self.crates))
            .map_err(crate::CordialError::from)?;
        Ok(CompletedContext {
            active: self,
            result: result?,
        })
    }
}

impl<R> CompletedContext<'_, R> {
    /// Retire payloads and capture variants only after all consumers succeeded.
    /// Consuming the phase prevents duplicate capture or a read after eviction.
    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn retain(self, after: &str) -> R {
        self.active
            .source
            .end_context(after, self.active.crates.context(), self.active.run);
        self.result
    }
}
