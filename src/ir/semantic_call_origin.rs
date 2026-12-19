//! Portable call provenance, kept separate from resolution and write authority.

use serde::{Deserialize, Serialize};

use super::SourceByteRange;

/// Where a semantic call came from in its enclosing source snapshot.
///
/// An invocation range locates generated behavior for display. It does not
/// locate a written call expression, even when expansion copied its tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SemanticCallOrigin {
    /// A call expression written directly in the function's source body.
    Written(SourceByteRange),
    /// A generated call attributed to the outermost written macro invocation.
    Expanded {
        /// The invocation in the enclosing function's source snapshot.
        invocation: SourceByteRange,
    },
    /// A call in a generated body, with no established source location.
    ExpansionOnly,
}

impl SemanticCallOrigin {
    /// The written expression's range, when this is a written call.
    ///
    /// This establishes provenance only; transformation contracts must still
    /// establish snapshot freshness, scope, and the other requirements to edit.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn written_range(&self) -> Option<&SourceByteRange> {
        match self {
            Self::Written(range) => Some(range),
            Self::Expanded { .. } | Self::ExpansionOnly => None,
        }
    }

    /// A source location for display, which may name a macro invocation.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn display_range(&self) -> Option<&SourceByteRange> {
        match self {
            Self::Written(range) | Self::Expanded { invocation: range } => Some(range),
            Self::ExpansionOnly => None,
        }
    }

    /// Translate function-relative coordinates into snapshot coordinates.
    #[tracing::instrument(level = "trace", skip(self))]
    pub(crate) fn moved_by(&self, anchor: usize) -> Self {
        let moved = |range: &SourceByteRange| (range.start() + anchor..range.end() + anchor).into();
        match self {
            Self::Written(range) => Self::Written(moved(range)),
            Self::Expanded { invocation } => Self::Expanded {
                invocation: moved(invocation),
            },
            Self::ExpansionOnly => Self::ExpansionOnly,
        }
    }
}
