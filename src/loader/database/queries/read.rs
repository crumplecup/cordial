//! Native keys and declaration presence belong to one immutable context read.

use std::path::Path;

use ra_ap_hir::Function;
use ra_ap_syntax::{TextRange, TextSize};

use super::{Absent, Presence, SemanticDatabase, persisted_evidence};
use crate::loader::database::{SourceDatabase, file_functions, item_key};
use crate::{CordialError, CordialResult, SemanticFunction, SemanticItemId};

pub(in crate::loader::database) type NativeSession<'db, 'brand> =
    salsa::Session<'db, 'brand, dyn SemanticDatabase>;

/// An immutable view of the cfg context currently applied to the database.
///
/// Functions found here retain the read's brand. Return owned semantic facts
/// from the closure before changing sources or entering another cfg context.
#[derive(Clone, Copy)]
pub struct ContextRead<'read, 'db, 'brand> {
    source: &'db SourceDatabase,
    session: &'read NativeSession<'db, 'brand>,
}

impl SourceDatabase {
    /// Read the current context, returning a result independent of its brand.
    ///
    /// Return owned evidence before editing sources or changing context:
    ///
    /// ```no_run
    /// fn evidence(
    ///     db: &cordial::SourceDatabase,
    ///     path: &std::path::Path,
    /// ) -> cordial::CordialResult<Vec<cordial::SemanticFunction>> {
    ///     db.read_context(|read| {
    ///         let mut facts = Vec::new();
    ///         for function in read.functions(path)? {
    ///             if let Some(evidence) = function.evidence()? {
    ///                 facts.push(evidence);
    ///             }
    ///         }
    ///         Ok(facts)
    ///     })
    /// }
    /// ```
    ///
    /// A context function cannot escape its read:
    ///
    /// ```compile_fail
    /// fn escape(db: &cordial::SourceDatabase, path: &std::path::Path) {
    ///     let function = db.read_context(|read| Ok(read.functions(path)?.next()));
    /// }
    /// ```
    ///
    /// Native cancellation is returned as a [`CordialError`] with its Salsa
    /// source preserved. Other panics propagate. Captured mutable state may be
    /// partially updated on cancellation; return owned batches to publish them
    /// only after a successful read.
    ///
    /// Changing the database while its context is borrowed is also rejected:
    ///
    /// ```compile_fail
    /// fn change(db: &mut cordial::SourceDatabase, path: &std::path::Path) {
    ///     db.read_context(|read| {
    ///         db.change_file(path, "pub fn replaced() {}".to_owned())?;
    ///         Ok(read.functions(path)?.count())
    ///     });
    /// }
    /// ```
    #[tracing::instrument(level = "trace", skip(self, job))]
    pub fn read_context<R>(
        &self,
        job: impl for<'read, 'brand> FnOnce(ContextRead<'read, '_, 'brand>) -> CordialResult<R>,
    ) -> CordialResult<R> {
        ra_ap_hir::attach_db(&self.db, || {
            with_session(&self.db, |session| {
                job(ContextRead {
                    source: self,
                    session,
                })
            })
        })
    }
}

impl<'read, 'db, 'brand> ContextRead<'read, 'db, 'brand> {
    /// The functions found in this file under the cfg currently in force.
    #[tracing::instrument(level = "trace", skip(self, path))]
    pub fn functions(
        self,
        path: &Path,
    ) -> CordialResult<impl Iterator<Item = ContextFunction<'read, 'db, 'brand>>> {
        let file = self.source.file_id(path)?;
        let key = super::FileKey::new_in(self.session, file, path.to_path_buf()).key();
        Ok(file_functions::functions_in_session(self.session, key)
            .iter()
            .map(move |written| ContextFunction {
                session: self.session,
                written,
            }))
    }

    /// Finish all worker reads before this capability can end. Worker handles
    /// share the storage; no database transition can occur during this borrow.
    #[cfg(feature = "tracing")]
    #[tracing::instrument(level = "trace", skip(self, functions))]
    pub(in crate::loader::database) fn prime(
        self,
        label: &str,
        functions: impl IntoIterator<Item = ContextFunction<'read, 'db, 'brand>>,
    ) {
        let definitions: Vec<_> = functions
            .into_iter()
            .map(|function| (*function.written.id(), *function.written.function()))
            .collect();
        self.source
            .prime(label, &definitions, |session, (id, function)| {
                let _ = evidence_of_written(session, *id, *function);
            });
    }

    /// Resolve a portable description in this context before reading its memo.
    #[tracing::instrument(level = "trace", skip(self, description))]
    pub(in crate::loader::database) fn described(
        self,
        description: String,
    ) -> Result<Present<'read, 'db, 'brand>, Absent> {
        let key = item_key::key_from_text(self.session.db().root_database(), description);
        Present::of_key(self.session, key)
    }
}

/// A function found by this read's native file query, without an escaping HIR ID.
#[derive(Clone, Copy)]
pub struct ContextFunction<'read, 'db, 'brand> {
    session: &'read NativeSession<'db, 'brand>,
    written: &'db file_functions::WrittenFunction,
}

impl ContextFunction<'_, '_, '_> {
    /// Its location in the written file, including an attribute macro's input.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn range(self) -> TextRange {
        TextRange::new(
            TextSize::from(*self.written.start()),
            TextSize::from(*self.written.end()),
        )
    }

    /// Its identity in this database's owned projection.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn definition(self) -> SemanticItemId {
        *self.written.id()
    }

    /// Owned evidence with source coordinates, ready to cross a context change.
    #[tracing::instrument(level = "trace", skip(self), err(level = "warn"))]
    pub fn evidence(self) -> CordialResult<Option<SemanticFunction>> {
        let facts =
            evidence_of_written(self.session, *self.written.id(), *self.written.function())?;
        Ok(facts.map(|facts| {
            if *self.written.expanded() {
                facts
            } else {
                facts.with_ranges_from(*self.written.start() as usize)
            }
        }))
    }
}

/// Presence and a native key adopted into the same immutable read session.
pub(in crate::loader::database) struct Present<'read, 'db, 'brand> {
    session: &'read NativeSession<'db, 'brand>,
    checked: Presence<'db>,
    key: salsa::Branded<'db, 'brand, item_key::ItemKey<'db>>,
}

impl<'read, 'db, 'brand> Present<'read, 'db, 'brand> {
    #[tracing::instrument(level = "trace", skip(session, key))]
    fn of_key(
        session: &'read NativeSession<'db, 'brand>,
        key: item_key::ItemKey<'db>,
    ) -> Result<Self, Absent> {
        Ok(Self::adopt(session, Presence::of_key(session.db(), key)?))
    }

    #[tracing::instrument(level = "trace", skip(session, function))]
    fn of_written(
        session: &'read NativeSession<'db, 'brand>,
        id: SemanticItemId,
        function: Function,
    ) -> Result<Self, Absent> {
        Ok(Self::adopt(
            session,
            Presence::of_written(session.db(), item_key::key_for(id), function)?,
        ))
    }

    #[tracing::instrument(level = "trace", skip(session, checked))]
    fn adopt(session: &'read NativeSession<'db, 'brand>, checked: Presence<'db>) -> Self {
        // The key was interned or recovered by this database's query and checked
        // against its current declarations before native adoption.
        Self {
            session,
            key: session.adopt(checked.key),
            checked,
        }
    }

    /// Read using the retained session; callers cannot supply another database.
    #[tracing::instrument(level = "trace", skip(self), err(level = "warn"))]
    pub(in crate::loader::database) fn evidence(&self) -> CordialResult<Option<SemanticFunction>> {
        let db = self.session.db();
        let facts = persisted_evidence::in_session(self.session, self.key).as_ref();
        super::finish_evidence(db, self.checked.key, facts)
    }

    /// Recompute for the differential audit without exposing the native handle.
    #[tracing::instrument(level = "trace", skip(self), err(level = "warn"))]
    pub(in crate::loader::database) fn recomputed_evidence(
        &self,
    ) -> CordialResult<Option<SemanticFunction>> {
        super::local_evidence(self.session.db(), self.checked.function)
    }
}

#[tracing::instrument(level = "trace", skip(db, job))]
fn with_session<R>(
    db: &dyn SemanticDatabase,
    job: impl for<'read, 'brand> FnOnce(&'read NativeSession<'_, 'brand>) -> CordialResult<R>,
) -> CordialResult<R> {
    salsa::with_session(db, job).map_err(CordialError::from)?
}

#[tracing::instrument(level = "trace", skip(session, function), err(level = "warn"))]
fn evidence_of_written(
    session: &NativeSession<'_, '_>,
    id: SemanticItemId,
    function: Function,
) -> CordialResult<Option<SemanticFunction>> {
    match Present::of_written(session, id, function) {
        Ok(present) => present.evidence(),
        Err(Absent::Unfound) => super::local_evidence(session.db(), function),
        Err(Absent::Undeclared) => Ok(None),
    }
}

/// Prime evidence using the worker's movement session. Persisted reads retain
/// both declaration presence and the native brand; generated functions still
/// use their process-local evidence when no portable description resolves them.
#[tracing::instrument(level = "trace", skip(session, function))]
pub(in crate::loader::database) fn evidence_of(
    session: &NativeSession<'_, '_>,
    function: Function,
) -> CordialResult<Option<SemanticFunction>> {
    let db = session.db();
    match Presence::of_function(db, function) {
        Ok(checked) => Present::adopt(session, checked).evidence(),
        Err(Absent::Unfound) => {
            let root = db.root_database();
            tracing::debug!(
                target: "cordial::semantic::identity",
                description = %item_key::key_text(root, item_key::key_of(root, ra_ap_hir::ModuleDef::Function(function))),
                "evidence computed in this process: the description does not find this function again"
            );
            super::local_evidence(db, function)
        }
        Err(absent) => {
            tracing::trace!(target: "cordial::semantic::identity", %absent, "a function the state in force does not have has no evidence");
            Ok(None)
        }
    }
}

/// A missing saved description performs no work. Native cancellation remains
/// inside the movement player and cannot become an ignored operational error.
#[tracing::instrument(level = "trace", skip(session, description), err(level = "warn"))]
pub(in crate::loader::database) fn evidence_by_description(
    session: &NativeSession<'_, '_>,
    description: String,
) -> CordialResult<Option<SemanticFunction>> {
    let key = item_key::key_from_text(session.db().root_database(), description);
    match Present::of_key(session, key) {
        Ok(present) => present.evidence(),
        Err(absent) => {
            tracing::debug!(target: "cordial::prime", %absent, "no evidence is asked of a function the state in force does not have");
            Ok(None)
        }
    }
}
