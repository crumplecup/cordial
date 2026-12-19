//! Convert typed HIR contracts to bounded shared-IR facts, never hover strings.

use ra_ap_hir::{Adt, Crate, Semantics, Type};
use ra_ap_ide_db::{RootDatabase, famous_defs::FamousDefs};
use tracing::instrument;

use crate::{SemanticReturnContract, SemanticType};

pub(super) use super::item_key::{definition, description, identity};

const MAX_TYPE_DEPTH: usize = 8;
const MAX_TYPE_NODES: usize = 64;

#[instrument(level = "trace", skip(db, ty))]
fn type_fact(db: &RootDatabase, ty: &Type<'_>) -> SemanticType {
    let mut remaining = MAX_TYPE_NODES;
    project_type(db, ty, 0, &mut remaining).unwrap_or(SemanticType::Unsupported)
}

/// Bound nesting and projected nodes while retaining the native borrowed types.
/// Exhaustion rejects this projection; unsupported children remain explicit.
#[instrument(level = "trace", skip(db, ty, remaining))]
fn project_type(
    db: &RootDatabase,
    ty: &Type<'_>,
    depth: usize,
    remaining: &mut usize,
) -> Option<SemanticType> {
    if depth >= MAX_TYPE_DEPTH || *remaining == 0 {
        return None;
    }
    *remaining -= 1;
    Some(if ty.is_unknown() {
        SemanticType::Unknown
    } else if ty.is_unit() {
        SemanticType::Unit
    } else if ty.is_never() {
        SemanticType::Never
    } else if let Some((adt, args)) = ty.as_adt_with_args() {
        // Native holes denote lifetime or const arguments. Dropping them would
        // conflate instantiations, so do not publish an ADT with missing args.
        if args.iter().any(Option::is_none) {
            return Some(SemanticType::Unsupported);
        }
        if args.len() > *remaining {
            return None;
        }
        let arguments = args
            .iter()
            .map(|arg| project_type(db, arg.as_ref()?, depth + 1, remaining))
            .collect::<Option<Vec<_>>>()?;
        SemanticType::Adt {
            definition: identity(db, adt.into()),
            label: adt.name(db).as_str().to_owned(),
            arguments,
        }
    } else if let Some(scalar) = ty.as_builtin() {
        SemanticType::Scalar(scalar.name().as_str().to_owned())
    } else {
        SemanticType::Unsupported
    })
}

#[instrument(level = "trace", skip(sema, krate, ty))]
pub(super) fn return_contract(
    sema: &Semantics<'_, RootDatabase>,
    krate: Crate,
    ty: &Type<'_>,
) -> SemanticReturnContract {
    if let Some(Adt::Enum(adt)) = ty.as_adt() {
        let Some(result) = FamousDefs(sema, krate).core_result_Result() else {
            return SemanticReturnContract::Unavailable;
        };
        if adt == result {
            let mut args = ty.type_arguments();
            let (Some(success), Some(error)) = (args.next(), args.next()) else {
                return SemanticReturnContract::Unavailable;
            };
            return SemanticReturnContract::Result {
                definition: identity(sema.db, result.into()),
                success: type_fact(sema.db, &success),
                error: type_fact(sema.db, &error),
            };
        }
    }
    SemanticReturnContract::Other(type_fact(sema.db, ty))
}

#[instrument(level = "trace", skip(contract))]
pub(super) fn incomplete(contract: &SemanticReturnContract) -> bool {
    match contract {
        SemanticReturnContract::Result { success, error, .. } => {
            [success, error].into_iter().any(incomplete_type)
        }
        SemanticReturnContract::Other(ty) => incomplete_type(ty),
        SemanticReturnContract::Unavailable => true,
    }
}

#[instrument(level = "trace", skip(ty))]
fn incomplete_type(ty: &SemanticType) -> bool {
    match ty {
        SemanticType::Unknown | SemanticType::Unsupported => true,
        SemanticType::Adt { arguments, .. } => arguments.iter().any(incomplete_type),
        SemanticType::Scalar(_) | SemanticType::Unit | SemanticType::Never => false,
    }
}
