//! Coordinate space of a body walk, before calls become portable evidence.

use ra_ap_syntax::TextRange;

use crate::{SemanticCallOrigin, SourceByteRange};

/// Only a written frame can interpret syntax offsets as source coordinates.
#[derive(Clone)]
pub(super) enum BodyOrigin {
    Written { anchor: usize },
    Expanded { invocation: SourceByteRange },
    ExpansionOnly,
}

impl BodyOrigin {
    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn call(&self, range: TextRange) -> SemanticCallOrigin {
        match self {
            Self::Written { anchor } => SemanticCallOrigin::Written(
                (usize::from(range.start()) - anchor..usize::from(range.end()) - anchor).into(),
            ),
            Self::Expanded { invocation } => SemanticCallOrigin::Expanded {
                invocation: invocation.clone(),
            },
            Self::ExpansionOnly => SemanticCallOrigin::ExpansionOnly,
        }
    }

    /// Nested expansions retain the outermost written invocation. Expansion
    /// offsets are never interpreted in the source file's coordinate space.
    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn expansion(&self, range: TextRange) -> Self {
        match self.call(range) {
            SemanticCallOrigin::Written(invocation) => Self::Expanded { invocation },
            SemanticCallOrigin::Expanded { invocation } => Self::Expanded { invocation },
            SemanticCallOrigin::ExpansionOnly => Self::ExpansionOnly,
        }
    }
}
