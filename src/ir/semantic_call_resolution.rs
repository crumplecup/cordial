//! A call's resolution carries only the evidence that applies to that state.

use serde::{Deserialize, Serialize};

use super::{SemanticCallTarget, SemanticCallee, SemanticItemId, SemanticReturnContract};

/// Resolution from the semantic database, independent of a call's source origin.
///
/// A function identity remains useful for reachability even when descriptive
/// callee facts are unavailable. Neither state grants authority to edit source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SemanticCallResolution {
    /// A resolved function or method with its descriptive evidence.
    Function {
        /// The definition, independent of its spelling at the call site.
        definition: SemanticItemId,
        /// The function's canonical name, crate, and path.
        callee: SemanticCallee,
        /// The instantiated output of this call.
        output: SemanticReturnContract,
    },
    /// A resolved function whose descriptive callee facts are unavailable.
    FunctionWithoutCallee {
        /// The resolved definition still contributes a call edge.
        definition: SemanticItemId,
        /// The instantiated output, independent of descriptive callee facts.
        output: SemanticReturnContract,
    },
    /// A closure, constructor, function pointer, or another non-function callable.
    OtherCallable {
        /// The instantiated output of this callable.
        output: SemanticReturnContract,
    },
    /// Resolution did not establish a callable or an instantiated output.
    Unresolved,
}

impl SemanticCallResolution {
    /// The resolved target, without descriptive or type evidence.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn target(&self) -> SemanticCallTarget {
        match self {
            Self::Function { definition, .. } | Self::FunctionWithoutCallee { definition, .. } => {
                SemanticCallTarget::Function(*definition)
            }
            Self::OtherCallable { .. } => SemanticCallTarget::OtherCallable,
            Self::Unresolved => SemanticCallTarget::Unresolved,
        }
    }

    /// The instantiated output, unavailable when no callable was resolved.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn output(&self) -> &SemanticReturnContract {
        match self {
            Self::Function { output, .. }
            | Self::FunctionWithoutCallee { output, .. }
            | Self::OtherCallable { output } => output,
            Self::Unresolved => &SemanticReturnContract::Unavailable,
        }
    }

    /// Descriptive facts, available only for a function with callee evidence.
    #[tracing::instrument(level = "trace", skip(self))]
    pub fn callee(&self) -> Option<&SemanticCallee> {
        match self {
            Self::Function { callee, .. } => Some(callee),
            Self::FunctionWithoutCallee { .. } | Self::OtherCallable { .. } | Self::Unresolved => {
                None
            }
        }
    }

    /// Remap both the target and the identities within its instantiated output.
    #[tracing::instrument(level = "trace", skip(self, map))]
    pub(crate) fn map_identities(
        &mut self,
        map: &mut impl FnMut(SemanticItemId) -> SemanticItemId,
    ) {
        match self {
            Self::Function {
                definition, output, ..
            }
            | Self::FunctionWithoutCallee { definition, output } => {
                *definition = map(*definition);
                *output = output.map_identities(map);
            }
            Self::OtherCallable { output } => *output = output.map_identities(map),
            Self::Unresolved => {}
        }
    }
}
