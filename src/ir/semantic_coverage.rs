//! Bounded coverage evidence from the semantic query graph.

use serde::{Deserialize, Serialize};

use super::SemanticItemId;

/// Why function-contract and source-call analysis cannot claim complete coverage.
/// These reasons describe analysis limitations, not whether an edit is permitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SemanticGapReason {
    /// A return contract contains an unknown or unsupported type.
    UnsupportedOutput,
    /// The declaration has no body available for analysis.
    MissingBody,
    /// The function body exists only in a macro expansion.
    GeneratedBody,
    /// A nested function needs a separate flow contract.
    NestedFunction,
    /// A closure needs a separate flow contract.
    Closure,
    /// A macro boundary prevents claiming coverage, even if expansion succeeds.
    MacroInvocation,
    /// A call could not be resolved to a callable.
    UnresolvedCall,
    /// A closure, constructor, or function pointer has no source-function edge.
    OtherCallable,
    /// This root reaches a source function that supplied no current direct facts.
    UnavailableCallee,
}

/// One function's coverage limitation, retained when another function reaches it.
/// Repeated occurrences of the same reason in a function are summarized once.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    derive_getters::Getters,
    derive_new::new,
)]
#[new(visibility = "pub(crate)")]
pub struct SemanticGap {
    #[getter(copy)]
    function: SemanticItemId,
    #[getter(copy)]
    reason: SemanticGapReason,
}

impl SemanticGap {
    /// Replace the session-local owner when evidence crosses an identity boundary.
    #[tracing::instrument(level = "trace", skip(self, map))]
    pub(crate) fn map_identity(
        &self,
        map: &mut impl FnMut(SemanticItemId) -> SemanticItemId,
    ) -> Self {
        Self::new(map(self.function), self.reason)
    }
}

/// Known gaps in the bounded function-contract and source-call analysis.
/// An empty inventory establishes coverage only for that analysis domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, derive_getters::Getters)]
pub struct SemanticCoverage {
    gaps: Vec<SemanticGap>,
}

impl SemanticCoverage {
    /// Normalize query contributions into a deterministic, per-function inventory.
    #[tracing::instrument(level = "trace", skip(gaps))]
    pub(crate) fn from_gaps(mut gaps: Vec<SemanticGap>) -> Self {
        gaps.sort();
        gaps.dedup();
        Self { gaps }
    }

    /// Whether this bounded analysis encountered no coverage limitations.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn is_complete(&self) -> bool {
        self.gaps.is_empty()
    }

    /// Replace owners and restore ordering after a context or process remaps IDs.
    #[tracing::instrument(level = "trace", skip(self, map))]
    pub(crate) fn map_identities(
        &self,
        map: &mut impl FnMut(SemanticItemId) -> SemanticItemId,
    ) -> Self {
        Self::from_gaps(self.gaps.iter().map(|gap| gap.map_identity(map)).collect())
    }
}
