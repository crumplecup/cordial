//! This module is concerned with finding methods that a given type provides.
//! For details about how this works in rustc, see the method lookup page in the
//! [rustc guide] and the corresponding code mostly in
//! [`rustc_hir_typeck/method/probe.rs`].
//!
//! [rustc guide]: https://rust-lang.github.io/rustc-guide/method-lookup.html
//! [`rustc_hir_typeck/method/probe.rs`]: https://github.com/rust-lang/rust/blob/5503df87342a73d0c29126a7e08dc9c1255c46ad/compiler/rustc_hir_typeck/src/method/probe.rs

mod confirm;
mod probe;

use either::Either;
use hir_expand::name::Name;
use salsa::SalsaValue;
use span::Edition;
use tracing::{debug, instrument};

use base_db::Crate;
use hir_def::{
    AssocItemId, BlockIdLt, BuiltinDeriveImplId, ConstId, FunctionId, GenericParamId, HasModule,
    ImplId, ItemContainerId, ModuleId, TraitId,
    attrs::AttrFlags,
    builtin_derive::BuiltinDeriveImplMethod,
    expr_store::{Body, path::GenericArgs as HirGenericArgs},
    hir::{ExprId, generics::GenericParams},
    lang_item::LangItems,
    nameres::{DefMap, block_def_map, crate_def_map},
    resolver::Resolver,
    signatures::{ConstSignature, FunctionSignature},
    unstable_features::UnstableFeatures,
};
use rustc_hash::{FxHashMap, FxHashSet};
use rustc_type_ir::{
    TypeFoldable, TypeVisitableExt, VisitorResult,
    fast_reject::{TreatParams, simplify_type},
    inherent::{BoundExistentialPredicates, IntoKind},
    try_visit,
};
use stdx::impl_from;
use triomphe::Arc;

use crate::{
    InferenceDiagnostic, Span, all_super_traits,
    db::HirDatabase,
    infer::{InferenceContext, unify::InferenceTable},
    lower::GenericPredicates,
    next_solver::{
        AnyImplId, Binder, ClauseKind, DbInterner, FnSig, GenericArgs, ParamEnv, PredicateKind,
        SimplifiedType, SolverDefId, TraitRef, Ty, TyKind, TypingMode, Unnormalized,
        infer::{
            BoundRegionConversionTime, DbInternerInferExt, InferCtxt, InferOk,
            resolve::ReplaceInferWithError,
            select::ImplSource,
            traits::{Obligation, ObligationCause, PredicateObligations},
        },
        obligation_ctxt::ObligationCtxt,
        util::clauses_as_obligations,
    },
    traits::ParamEnvAndCrate,
};

pub use self::probe::{
    Candidate, CandidateKind, CandidateStep, CandidateWithPrivate, Mode, Pick, PickKind,
};

pub struct MethodResolutionContext<'a, 'db> {
    pub infcx: &'a InferCtxt<'db>,
    pub resolver: &'a Resolver<'db>,
    pub param_env: ParamEnv<'db>,
    /// The traits in scope when the caller says them, and when it does not (`None`) those of the resolver, asked for by the name of the method when a method is looked up by name:
    /// what asks depends on the traits of the module that have an item of that name, and not on every trait the module has.
    pub traits_in_scope: Option<&'a FxHashSet<TraitId>>,
    pub edition: Edition,
    pub features: &'a UnstableFeatures,
    pub call_span: Span,
    pub receiver_span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub enum CandidateId {
    FunctionId(FunctionId),
    ConstId(ConstId),
}
impl_from!(FunctionId, ConstId for CandidateId);

impl CandidateId {
    fn container(self, db: &dyn HirDatabase) -> ItemContainerId {
        match self {
            CandidateId::FunctionId(id) => id.loc(db).container,
            CandidateId::ConstId(id) => id.loc(db).container,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MethodCallee<'db> {
    /// Impl method ID, for inherent methods, or trait method ID, otherwise.
    pub def_id: FunctionId,
    pub args: GenericArgs<'db>,

    /// Instantiated method signature, i.e., it has been
    /// instantiated, normalized, and has had late-bound
    /// lifetimes replaced with inference variables.
    pub sig: FnSig<'db>,
}

#[derive(Debug)]
pub enum MethodError<'db> {
    /// Did not find an applicable method.
    NoMatch,

    /// Multiple methods might apply.
    Ambiguity(Vec<CandidateSource>),

    /// Found an applicable method, but it is not visible.
    PrivateMatch(Pick<'db>),

    /// Found a `Self: Sized` bound where `Self` is a trait object.
    IllegalSizedBound { candidates: Vec<FunctionId>, needs_mut: bool },

    /// Error has already been emitted, no need to emit another one.
    ErrorReported,
}

// A pared down enum describing just the places from which a method
// candidate can arise. Used for error reporting only.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CandidateSource {
    Impl(AnyImplId),
    Trait(TraitId),
}

impl<'db> InferenceContext<'db> {
    /// Performs method lookup. If lookup is successful, it will return the callee
    /// and store an appropriate adjustment for the self-expr. In some cases it may
    /// report an error (e.g., invoking the `drop` method).
    #[instrument(level = "debug", skip(self))]
    pub(crate) fn lookup_method_including_private(
        &mut self,
        self_ty: Ty<'db>,
        name: Name,
        generic_args: Option<&HirGenericArgs>,
        receiver: ExprId,
        call_expr: ExprId,
    ) -> Result<(MethodCallee<'db>, bool), MethodError<'db>> {
        let (pick, is_visible) = match self.lookup_probe(call_expr, receiver, name, self_ty) {
            Ok(it) => (it, true),
            Err(MethodError::PrivateMatch(it)) => {
                // FIXME: Report error.
                (it, false)
            }
            Err(err) => return Err(err),
        };

        let result = self.confirm_method(&pick, self_ty, call_expr, generic_args);
        debug!("result = {:?}", result);

        if result.illegal_sized_bound {
            self.push_diagnostic(InferenceDiagnostic::MethodCallIllegalSizedBound { call_expr });
        }

        self.write_expr_adj(receiver, result.adjustments);
        self.write_method_resolution(call_expr, result.callee.def_id, result.callee.args);

        Ok((result.callee, is_visible))
    }

    #[instrument(level = "debug", skip(self))]
    pub(crate) fn lookup_probe(
        &self,
        call_expr: ExprId,
        receiver: ExprId,
        method_name: Name,
        self_ty: Ty<'db>,
    ) -> probe::PickResult<'db> {
        self.with_method_resolution(call_expr.into(), receiver.into(), |ctx| {
            let pick = ctx.probe_for_name(probe::Mode::MethodCall, method_name, self_ty)?;
            Ok(pick)
        })
    }

    pub(crate) fn with_method_resolution<R>(
        &self,
        call_span: Span,
        receiver_span: Span,
        f: impl FnOnce(&MethodResolutionContext<'_, 'db>) -> R,
    ) -> R {
        let ctx = MethodResolutionContext {
            infcx: &self.table.infer_ctxt,
            resolver: &self.resolver,
            param_env: self.table.param_env,
            traits_in_scope: None,
            edition: self.edition,
            features: self.features,
            call_span,
            receiver_span,
        };
        f(&ctx)
    }
}

/// Used by `FnCtxt::lookup_method_for_operator` with `-Znext-solver`.
///
/// With `AsRigid` we error on `impl Opaque: NotInItemBounds` while
/// `AsInfer` just treats it as ambiguous and succeeds. This is necessary
/// as we want `FnCtxt::check_expr_call` to treat not-yet-defined opaque
/// types as rigid to support `impl Deref<Target = impl FnOnce()>` and
/// `Box<impl FnOnce()>`.
///
/// We only want to treat opaque types as rigid if we need to eagerly choose
/// between multiple candidates. We otherwise treat them as ordinary inference
/// variable to avoid rejecting otherwise correct code.
#[derive(Debug)]
pub(super) enum TreatNotYetDefinedOpaques {
    AsInfer,
    AsRigid,
}

impl<'db> InferenceTable<'db> {
    /// `lookup_method_in_trait` is used for overloaded operators.
    /// It does a very narrow slice of what the normal probe/confirm path does.
    /// In particular, it doesn't really do any probing: it simply constructs
    /// an obligation for a particular trait with the given self type and checks
    /// whether that trait is implemented.
    #[instrument(level = "debug", skip(self))]
    pub(super) fn lookup_method_for_operator(
        &self,
        cause: ObligationCause,
        trait_def_id: TraitId,
        method_item: FunctionId,
        self_ty: Ty<'db>,
        opt_rhs_ty: Option<Ty<'db>>,
        treat_opaques: TreatNotYetDefinedOpaques,
    ) -> Option<InferOk<'db, MethodCallee<'db>>> {
        // Construct a trait-reference `self_ty : Trait<input_tys>`
        let args = GenericArgs::for_item(
            self.interner(),
            trait_def_id.into(),
            |param_idx, param_id, _, _| match param_id {
                GenericParamId::LifetimeParamId(_) | GenericParamId::ConstParamId(_) => {
                    unreachable!("did not expect operator trait to have lifetime/const")
                }
                GenericParamId::TypeParamId(_) => {
                    if param_idx == 0 {
                        self_ty.into()
                    } else if let Some(rhs_ty) = opt_rhs_ty {
                        assert_eq!(param_idx, 1, "did not expect >1 param on operator trait");
                        rhs_ty.into()
                    } else {
                        // FIXME: We should stop passing `None` for the failure case
                        // when probing for call exprs. I.e. `opt_rhs_ty` should always
                        // be set when it needs to be.
                        self.var_for_def(param_id, cause.span())
                    }
                }
            },
        );

        let obligation = Obligation::new(
            self.interner(),
            cause,
            self.param_env,
            TraitRef::new_from_args(self.interner(), trait_def_id.into(), args),
        );

        // Now we want to know if this can be matched
        let matches_trait = match treat_opaques {
            TreatNotYetDefinedOpaques::AsInfer => self.infer_ctxt.predicate_may_hold(&obligation),
            TreatNotYetDefinedOpaques::AsRigid => {
                self.infer_ctxt.predicate_may_hold_opaque_types_jank(&obligation)
            }
        };

        if !matches_trait {
            debug!("--> Cannot match obligation");
            // Cannot be matched, no such method resolution is possible.
            return None;
        }

        // Trait must have a method named `m_name` and it should not have
        // type parameters or early-bound regions.
        let interner = self.interner();

        let def_id = method_item;

        debug!("lookup_in_trait_adjusted: method_item={:?}", method_item);
        let mut obligations = PredicateObligations::new();

        // Instantiate late-bound regions and instantiate the trait
        // parameters into the method type to get the actual method type.
        //
        // N.B., instantiate late-bound regions before normalizing the
        // function signature so that normalization does not need to deal
        // with bound regions.
        let fn_sig = self
            .db
            .callable_item_signature(method_item.into())
            .instantiate(interner, args)
            .skip_norm_wip();
        let fn_sig = self.infer_ctxt.instantiate_binder_with_fresh_vars(
            cause.span(),
            BoundRegionConversionTime::FnCall,
            fn_sig,
        );

        // Register obligations for the parameters. This will include the
        // `Self` parameter, which in turn has a bound of the main trait,
        // so this also effectively registers `obligation` as well. (We
        // used to register `obligation` explicitly, but that resulted in
        // double error messages being reported.)
        //
        // Note that as the method comes from a trait, it should not have
        // any late-bound regions appearing in its bounds.
        let bounds = GenericPredicates::query_all(self.db, method_item.into());
        let bounds = clauses_as_obligations(
            bounds.iter_instantiated(interner, args.as_slice()).map(Unnormalized::skip_norm_wip),
            cause,
            self.param_env,
        );

        obligations.extend(bounds);

        // Also add an obligation for the method type being well-formed.
        debug!(
            "lookup_method_in_trait: matched method fn_sig={:?} obligation={:?}",
            fn_sig, obligation
        );
        for ty in fn_sig.inputs_and_output {
            obligations.push(Obligation::new(
                interner,
                obligation.cause,
                self.param_env,
                Binder::dummy(PredicateKind::Clause(ClauseKind::WellFormed(ty.into()))),
            ));
        }

        let callee = MethodCallee { def_id, args, sig: fn_sig };
        debug!("callee = {:?}", callee);

        Some(InferOk { obligations, value: callee })
    }
}

pub fn lookup_impl_const<'db>(
    infcx: &InferCtxt<'db>,
    env: ParamEnv<'db>,
    const_id: ConstId,
    subs: GenericArgs<'db>,
) -> (ConstId, GenericArgs<'db>) {
    let interner = infcx.interner;
    let db = interner.db;

    let trait_id = match const_id.loc(db).container {
        ItemContainerId::TraitId(id) => id,
        _ => return (const_id, subs),
    };
    let trait_ref = TraitRef::new_from_args(interner, trait_id.into(), subs);

    let const_signature = ConstSignature::of(db, const_id);
    let name = match const_signature.name.as_ref() {
        Some(name) => name,
        None => return (const_id, subs),
    };

    lookup_impl_assoc_item_for_trait_ref(infcx, trait_ref, env, name)
        .and_then(|assoc| {
            if let (Either::Left(AssocItemId::ConstId(id)), s) = assoc {
                Some((id, s))
            } else {
                None
            }
        })
        .unwrap_or((const_id, subs))
}

/// Checks if the self parameter of `Trait` method is the `dyn Trait` and we should
/// call the method using the vtable.
pub fn is_dyn_method<'db>(
    interner: DbInterner<'db>,
    _env: ParamEnv<'db>,
    func: FunctionId,
    fn_subst: GenericArgs<'db>,
) -> Option<usize> {
    let db = interner.db;

    let ItemContainerId::TraitId(trait_id) = func.loc(db).container else {
        return None;
    };
    let trait_params = GenericParams::of(db, trait_id.into()).len();
    let fn_params = fn_subst.len() - trait_params;
    let trait_ref = TraitRef::new_from_args(
        interner,
        trait_id.into(),
        GenericArgs::new_from_slice(&fn_subst[..trait_params]),
    );
    let self_ty = trait_ref.self_ty();
    if let TyKind::Dynamic(d, _) = self_ty.kind() {
        // rustc doesn't accept `impl Foo<2> for dyn Foo<5>`, so if the trait id is equal, no matter
        // what the generics are, we are sure that the method is come from the vtable.
        let is_my_trait_in_bounds = d
            .principal_def_id()
            .is_some_and(|trait_| all_super_traits(db, trait_.0).contains(&trait_id));
        if is_my_trait_in_bounds {
            return Some(fn_params);
        }
    }
    None
}

/// Looks up the impl method that actually runs for the trait method `func`.
///
/// Returns `func` if it's not a method defined in a trait or the lookup failed.
pub(crate) fn lookup_impl_method_query<'db>(
    db: &'db dyn HirDatabase,
    env: ParamEnvAndCrate<'db>,
    func: FunctionId,
    fn_subst: GenericArgs<'db>,
) -> (Either<FunctionId, (BuiltinDeriveImplId, BuiltinDeriveImplMethod)>, GenericArgs<'db>) {
    let interner = DbInterner::new_with(db, env.krate);
    let infcx = interner.infer_ctxt().build(TypingMode::PostAnalysis);

    let ItemContainerId::TraitId(trait_id) = func.loc(db).container else {
        return (Either::Left(func), fn_subst);
    };
    let trait_params = GenericParams::of(db, trait_id.into()).len();
    let trait_ref = TraitRef::new_from_args(
        interner,
        trait_id.into(),
        GenericArgs::new_from_slice(&fn_subst[..trait_params]),
    );

    let name = &FunctionSignature::of(db, func).name;
    let Some((impl_fn, impl_subst)) =
        lookup_impl_assoc_item_for_trait_ref(&infcx, trait_ref, env.param_env, name).and_then(
            |(assoc, impl_args)| {
                let assoc = match assoc {
                    Either::Left(AssocItemId::FunctionId(id)) => Either::Left(id),
                    Either::Right(it) => Either::Right(it),
                    _ => return None,
                };
                Some((assoc, impl_args))
            },
        )
    else {
        return (Either::Left(func), fn_subst);
    };

    (
        impl_fn,
        GenericArgs::new_from_iter(impl_subst.iter().chain(fn_subst.iter().skip(trait_params))),
    )
}

fn lookup_impl_assoc_item_for_trait_ref<'db>(
    infcx: &InferCtxt<'db>,
    trait_ref: TraitRef<'db>,
    env: ParamEnv<'db>,
    name: &Name,
) -> Option<(Either<AssocItemId, (BuiltinDeriveImplId, BuiltinDeriveImplMethod)>, GenericArgs<'db>)>
{
    let (impl_id, impl_subst) = find_matching_impl(infcx, env, trait_ref)?;
    let impl_id = match impl_id {
        AnyImplId::ImplId(it) => it,
        AnyImplId::BuiltinDeriveImplId(impl_) => {
            return impl_
                .loc(infcx.interner.db)
                .trait_
                .get_method(name.symbol())
                .map(|method| (Either::Right((impl_, method)), impl_subst));
        }
    };
    let item =
        impl_id.assoc_items(infcx.interner.db).iter().find_map(|(n, it)| match *it {
            AssocItemId::FunctionId(f) => (n == name).then_some(AssocItemId::FunctionId(f)),
            AssocItemId::ConstId(c) => (n == name).then_some(AssocItemId::ConstId(c)),
            AssocItemId::TypeAliasId(_) => None,
        })?;
    Some((Either::Left(item), impl_subst))
}

pub(crate) fn find_matching_impl<'db>(
    infcx: &InferCtxt<'db>,
    env: ParamEnv<'db>,
    trait_ref: TraitRef<'db>,
) -> Option<(AnyImplId, GenericArgs<'db>)> {
    let trait_ref = infcx.at(&ObligationCause::dummy(), env).deeply_normalize(trait_ref).ok()?;

    let obligation = Obligation::new(infcx.interner, ObligationCause::dummy(), env, trait_ref);

    let selection = infcx.select(&obligation).ok()??;

    // Currently, we use a fulfillment context to completely resolve
    // all nested obligations. This is because they can inform the
    // inference of the impl's type parameters.
    let mut ocx = ObligationCtxt::new(infcx);
    let impl_source = selection.map(|obligation| ocx.register_obligation(obligation));

    let errors = ocx.evaluate_obligations_error_on_ambiguity();
    if !errors.is_empty() {
        return None;
    }

    let impl_source = infcx.resolve_vars_if_possible(impl_source);
    if impl_source.has_non_region_infer() {
        return None;
    }

    // Selection may leave region inference variables unresolved; replace them before they escape
    // this inference context.
    //
    // FIXME: decide whether inferred regions should be replaced with error or erased.
    match impl_source {
        ImplSource::UserDefined(impl_source) => Some((
            impl_source.impl_def_id,
            impl_source.args.fold_with(&mut ReplaceInferWithError::new(infcx.interner)),
        )),
        ImplSource::Param(_) | ImplSource::Builtin(..) => None,
    }
}

#[salsa::tracked(returns(ref), persist)]
fn crates_containing_incoherent_inherent_impls(db: &dyn HirDatabase, krate: Crate) -> Box<[Crate]> {
    let _p = tracing::info_span!("crates_containing_incoherent_inherent_impls").entered();
    // We assume that only sysroot crates contain `#[rustc_has_incoherent_inherent_impls]`
    // impls, since this is an internal feature and only std uses it.
    krate.transitive_deps(db).into_iter().filter(|krate| krate.origin(db).is_lang()).collect()
}

pub fn with_incoherent_inherent_impls<'db>(
    db: &'db dyn HirDatabase,
    krate: Crate,
    self_ty: &SimplifiedType<'db>,
    mut callback: impl FnMut(&[ImplId]),
) {
    let has_incoherent_impls = match self_ty.def() {
        Some(def_id) => match def_id.try_into() {
            Ok(def_id) => AttrFlags::query(db, def_id)
                .contains(AttrFlags::RUSTC_HAS_INCOHERENT_INHERENT_IMPLS),
            Err(()) => true,
        },
        _ => true,
    };
    if !has_incoherent_impls {
        return;
    }
    let _p = tracing::info_span!("incoherent_inherent_impls").entered();
    let crates = crates_containing_incoherent_inherent_impls(db, krate);
    for &krate in crates {
        crate_inherent_impls_for_type(db, krate, self_ty, None, &mut callback);
    }
}

/// What a reader of the impls of a crate says it read, as a key of the crate: the trait has impls, the impls of a trait for a type, the blanket impls of a trait, the inherent
/// impls of a type. There is no query for any of them: a query for each (crate, trait, type) of the hundreds of crates a package depends on was 6.8 million runs in a cold
/// run of cordial. A reader says which key it read (`salsa::keyed::read`), and the cell of the crate's impls says which keys changed when it is made again.
#[derive(Hash)]
enum ImplKeyKind<'a> {
    TraitType(TraitId, &'a saved::SavedSimplified),
    Blanket(TraitId),
    /// The inherent impls of a type that have an item of the name, or all of them when there is none.
    Inherent(&'a saved::SavedSimplified, Option<&'a Name>),
}

/// The key, from what it is of: a hash that is the same in every process, as a key that is no interned value of the database.
fn impl_key(krate: Crate, kind: ImplKeyKind<'_>) -> salsa::Id {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    salsa::plumbing::AsId::as_id(&krate).as_bits().hash(&mut hasher);
    kind.hash(&mut hasher);
    salsa::Id::from_bits(hasher.finish() | 1)
}

/// The kind of the keys the cell of a crate's trait impls owns: the impls of a trait for a type, and a trait's blanket impls.
const TRAIT_IMPL_KEYS: u32 = 11;
/// The kind of the keys the cell of a crate's inherent impls owns: the impls of a type, all of them or those with an item of a name.
const INHERENT_IMPL_KEYS: u32 = 12;

/// What each key of one kind of a crate holds, as numbers, in the revision they were made in: within it the cell they are made from is not written.
type KeyNumbers = std::sync::Mutex<FxHashMap<(Crate, u32), (salsa::Revision, Arc<FxHashMap<salsa::Id, u64>>)>>;

#[derive(Default)]
struct DescribedImplKeys(KeyNumbers);

fn number_of(hash: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = rustc_hash::FxHasher::default();
    hash.hash(&mut hasher);
    hasher.finish()
}

/// What `key` of `kind` holds in `krate` now, from the numbers `make` gives of the cell that owns them. A key nothing holds has a number too.
fn impl_key_holds(db: &dyn HirDatabase, krate: Crate, kind: u32, key: salsa::Id, make: impl FnOnce() -> FxHashMap<salsa::Id, u64>) -> u64 {
    let now = salsa::plumbing::current_revision(db);
    let kept = salsa::plumbing::extension::<DescribedImplKeys, _>(db);
    let numbers = {
        let held = kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        held.get(&(krate, kind)).filter(|(revision, _)| *revision == now).map(|(_, numbers)| Arc::clone(numbers))
    };
    let numbers = numbers.unwrap_or_else(|| {
        let numbers = Arc::new(make());
        kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert((krate, kind), (now, Arc::clone(&numbers)));
        numbers
    });
    number_of(&numbers.get(&key))
}

// A describer is called while a result that read the key is compared: the cell was read before the key, so it is current, and reading it runs nothing.
fn trait_impl_key_holds(db: &dyn HirDatabase, scope: salsa::Id, key: salsa::Id) -> Option<u64> {
    let krate: Crate = salsa::plumbing::FromId::from_id(scope);
    let holds = salsa::keyed::unrecorded(db, || {
        impl_key_holds(db, krate, TRAIT_IMPL_KEYS, key, || {
            impls_by_key(trait_impls_cell(db, krate).impls(db))
                .into_iter()
                .map(|((trait_, ty), number)| {
                    let kind = match &ty {
                        None => ImplKeyKind::Blanket(trait_),
                        Some(ty) => ImplKeyKind::TraitType(trait_, ty),
                    };
                    (impl_key(krate, kind), number)
                })
                .collect()
        })
    })
    .0;
    Some(holds)
}

fn inherent_impl_key_holds(db: &dyn HirDatabase, scope: salsa::Id, key: salsa::Id) -> Option<u64> {
    let krate: Crate = salsa::plumbing::FromId::from_id(scope);
    let holds = salsa::keyed::unrecorded(db, || {
        impl_key_holds(db, krate, INHERENT_IMPL_KEYS, key, || {
            let mut numbers = FxHashMap::default();
            for (self_ty, found) in &inherent_impls_cell(db, krate).impls(db).map {
                let Ok(saved) = saved::SavedSimplified::of::<serde::de::value::Error>(self_ty) else { continue };
                numbers.insert(impl_key(krate, ImplKeyKind::Inherent(&saved, None)), number_of(found));
                let mut named: FxHashMap<Name, Vec<ImplId>> = FxHashMap::default();
                for &impl_ in found.iter() {
                    for (name, _) in impl_.assoc_items(db).iter() {
                        let of_name = named.entry(name.clone()).or_default();
                        if of_name.last() != Some(&impl_) {
                            of_name.push(impl_);
                        }
                    }
                }
                for (name, with_the_item) in named {
                    numbers.insert(impl_key(krate, ImplKeyKind::Inherent(&saved, Some(&name))), number_of(&with_the_item.as_slice()));
                }
            }
            numbers
        })
    })
    .0;
    Some(holds)
}

/// Say what the keys of the impls of a crate hold, so that what a flip computed by reading them is kept by it.
#[tracing::instrument(level = "debug", skip(db))]
pub fn describe_impl_keys(db: &mut dyn salsa::Database) {
    <dyn salsa::Database>::describe_keys::<dyn HirDatabase>(db, TRAIT_IMPL_KEYS, trait_impl_key_holds);
    <dyn salsa::Database>::describe_keys::<dyn HirDatabase>(db, INHERENT_IMPL_KEYS, inherent_impl_key_holds);
}

/// Whether the impls of `krate` are asked by key: those of a crate of the workspace, which a flip of its cfg changes. A library's never change, and what asks for
/// them depends on nothing that does: a query for each (crate, trait, type) of the hundreds of crates a package depends on was 6.8 million runs in a cold run
/// of cordial, for answers that a lookup in the crate's index gives.
fn impls_are_asked_by_key(db: &dyn HirDatabase, krate: Crate) -> bool {
    krate.origin(db).is_local()
}

/// The inherent impls of a crate, in a cell that what reads them reads by key (see [`TraitImplsCellLt`]).
#[salsa::tracked(debug, persist)]
struct InherentImplsCellLt<'db> {
    #[returns(copy)]
    krate: Crate,
    #[tracked]
    #[returns(ref)]
    impls: InherentImpls<'db>,
}

#[salsa::tracked(returns(copy), persist)]
fn inherent_impls_cell(db: &dyn HirDatabase, krate: Crate) -> InherentImplsCellLt<'_> {
    let impls = InherentImpls { map: inherent_impls_for_crate(db, krate).map.clone() };
    touch_the_inherent_impls_that_changed(db, krate, &impls);
    InherentImplsCellLt::new(db, krate, impls)
}

/// The inherent impls of a type, each with the names of its items.
type InherentSummary = FxHashMap<ImplId, FxHashSet<Name>>;

/// What the inherent impls of a crate were when they were last made in this database: for each type, its impls and the names of their items.
#[derive(Default)]
struct PreviousInherent(std::sync::Mutex<FxHashMap<Crate, FxHashMap<saved::SavedSimplified, InherentSummary>>>);

/// Say which types of the crate have other inherent impls than when they were last made in this database, and by which names of items they are looked up: those of the impls that
/// came or went. Every type of the crate when they were not made before.
fn inherent_summaries(db: &dyn HirDatabase, impls: &InherentImpls<'_>) -> FxHashMap<saved::SavedSimplified, InherentSummary> {
    let mut now: FxHashMap<saved::SavedSimplified, InherentSummary> = FxHashMap::default();
    for (self_ty, found) in &impls.map {
        if let Ok(saved) = saved::SavedSimplified::of::<serde::de::value::Error>(self_ty) {
            let summary = found
                .iter()
                .map(|&impl_| (impl_, impl_.assoc_items(db).iter().map(|(name, _)| name.clone()).collect::<FxHashSet<Name>>()))
                .collect();
            now.insert(saved, summary);
        }
    }
    now
}

fn touch_the_inherent_impls_that_changed(db: &dyn HirDatabase, krate: Crate, impls: &InherentImpls<'_>) {
    let now = inherent_summaries(db, impls);
    let kept = salsa::plumbing::extension::<PreviousInherent, _>(db);
    let before = kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(krate, now.clone());
    let Some(before) = before else {
        tracing::debug!(target: "cordial::keyed", krate = ?krate, "every key of the inherent impls of the crate is touched: no impls before them in this database to say what changed");
        salsa::keyed::touch_all(db, salsa::plumbing::AsId::as_id(&krate));
        return;
    };
    let empty = InherentSummary::default();
    let touch = |ty: &saved::SavedSimplified, then: &InherentSummary, now: &InherentSummary| {
        let came_or_went: Vec<&FxHashSet<Name>> = now
            .iter()
            .filter(|(impl_, _)| !then.contains_key(*impl_))
            .chain(then.iter().filter(|(impl_, _)| !now.contains_key(*impl_)))
            .map(|(_, names)| names)
            .collect();
        if came_or_went.is_empty() {
            return;
        }
        salsa::keyed::touch(db, impl_key(krate, ImplKeyKind::Inherent(ty, None)));
        for name in came_or_went.into_iter().flatten() {
            salsa::keyed::touch(db, impl_key(krate, ImplKeyKind::Inherent(ty, Some(name))));
        }
    };
    for (ty, found) in &now {
        touch(ty, before.get(ty).unwrap_or(&empty), found);
    }
    for (ty, then) in before.iter().filter(|(ty, _)| !now.contains_key(*ty)) {
        touch(ty, then, &empty);
    }
}

/// The impls of the crate for the type, read by the key of the type: what asks depends on the impls of that type and not on the index of every type the crate has an impl
/// for, which an impl added or gated for another type changes. The impls that have an item of `name` are taken from them by what each says. A type that a saved state
/// cannot hold, and a crate that is a library, are read from the index.
fn crate_inherent_impls_for_type<'db>(
    db: &'db dyn HirDatabase,
    krate: Crate,
    self_ty: &SimplifiedType<'db>,
    name: Option<&Name>,
    callback: &mut dyn FnMut(&[ImplId]),
) {
    match saved::SavedSimplified::of::<serde::de::value::Error>(self_ty) {
        Ok(ty) if impls_are_asked_by_key(db, krate) => {
            let cell = inherent_impls_cell(db, krate);
            let (found, durability) = salsa::keyed::unrecorded(db, || cell.impls(db).for_self_ty(self_ty));
            salsa::keyed::read_of(db, INHERENT_IMPL_KEYS, salsa::plumbing::AsId::as_id(&krate), impl_key(krate, ImplKeyKind::Inherent(&ty, name)), durability);
            match name {
                None => callback(found),
                Some(name) => {
                    let with_the_item: Vec<ImplId> =
                        found.iter().copied().filter(|&impl_| impl_.assoc_items(db).iter().any(|(item, _)| item == name)).collect();
                    callback(&with_the_item);
                }
            }
        }
        _ => callback(InherentImpls::for_crate(db, krate).for_self_ty(self_ty)),
    }
}

pub fn simplified_type_module(db: &dyn HirDatabase, ty: &SimplifiedType<'_>) -> Option<ModuleId> {
    match ty.def()? {
        SolverDefId::AdtId(id) => Some(id.module(db)),
        SolverDefId::TypeAliasId(id) => Some(id.module(db)),
        SolverDefId::TraitId(id) => Some(id.module(db)),
        _ => None,
    }
}

pub mod stable;
mod saved;

#[derive(Debug, Clone, PartialEq, Eq, SalsaValue)]
pub struct InherentImpls<'db> {
    // SAFETY: necessary due to `SimplifiedType<'db>`.
    // It's safe to retain, as it only contains `SolverDefId<'db>` (which is `SalsaValue`),
    // and no `&'db` references.
    #[salsa_value(unsafe(prove(SolverDefId<'db>: SalsaValue)))]
    map: FxHashMap<SimplifiedType<'db>, Box<[ImplId]>>,
}

/// The inherent impls of a crate. Saved with the database: what it holds is ids, which are saved
/// too, and it is made from every impl of the crate, which is most of what a restored run would
/// otherwise do again for a dependency.
#[salsa::tracked(returns(ref), persist)]
fn inherent_impls_for_crate(db: &dyn HirDatabase, krate: Crate) -> InherentImpls<'_> {
    let _p = tracing::info_span!("inherent_impls_in_crate_query", ?krate).entered();

    let crate_def_map = crate_def_map(db, krate);

    InherentImpls::collect_def_map(db, crate_def_map)
}

#[salsa::tracked]
impl<'db> InherentImpls<'db> {
    pub fn for_crate(db: &'db dyn HirDatabase, krate: Crate) -> &'db InherentImpls<'db> {
        inherent_impls_for_crate(db, krate)
    }

    #[salsa::tracked(returns(ref))]
    pub fn for_block(
        db: &'db dyn HirDatabase,
        block: BlockIdLt<'db>,
    ) -> Option<Box<InherentImpls<'db>>> {
        let _p = tracing::info_span!("inherent_impls_in_block_query").entered();

        let block_def_map = block_def_map(db, block);
        let result = Self::collect_def_map(db, block_def_map);
        if result.map.is_empty() { None } else { Some(Box::new(result)) }
    }
}

impl<'db> InherentImpls<'db> {
    fn collect_def_map(db: &'db dyn HirDatabase, def_map: &'db DefMap) -> Self {
        let mut map = FxHashMap::default();
        collect(db, def_map, &mut map);
        let mut map = map
            .into_iter()
            .map(|(self_ty, impls)| (self_ty, impls.into_boxed_slice()))
            .collect::<FxHashMap<_, _>>();
        map.shrink_to_fit();
        return Self { map };

        fn collect<'db>(
            db: &'db dyn HirDatabase,
            def_map: &DefMap,
            map: &mut FxHashMap<SimplifiedType<'db>, Vec<ImplId>>,
        ) {
            // The impls of each module are read as the key of its impls, which a name added to the module does not change: the
            // index depends on the modules there are and on what each has of these, and not on every name in every module.
            for module_id in def_map.module_ids(db) {
                let scope = def_map.scope_impls(db, module_id);
                for impl_id in scope.inherent_impls() {
                    let interner = DbInterner::new_no_crate(db);
                    let self_ty = db.impl_self_ty(impl_id);
                    let self_ty = self_ty.instantiate_identity().skip_norm_wip();
                    if let Some(self_ty) =
                        simplify_type(interner, self_ty, TreatParams::InstantiateWithInfer)
                    {
                        map.entry(self_ty).or_default().push(impl_id);
                    }
                }

                // To better support custom derives, collect impls in all unnamed const items.
                // const _: () = { ... };
                for konst in scope.unnamed_consts() {
                    let body = Body::of(db, konst.into());
                    for (_, block_def_map) in body.blocks(db) {
                        collect(db, block_def_map, map);
                    }
                }
            }
        }
    }

    pub fn for_self_ty(&self, self_ty: &SimplifiedType<'db>) -> &[ImplId] {
        self.map.get(self_ty).map(|it| &**it).unwrap_or_default()
    }

    pub fn for_each_crate_and_block(
        db: &'db dyn HirDatabase,
        krate: Crate,
        block: Option<BlockIdLt<'db>>,
        for_each: &mut dyn FnMut(&InherentImpls<'db>),
    ) {
        let blocks = std::iter::successors(block, |block| block.module(db).block(db));
        blocks.filter_map(|block| Self::for_block(db, block).as_deref()).for_each(&mut *for_each);
        for_each(Self::for_crate(db, krate));
    }

    /// [`Self::for_each_crate_and_block`] for the impls of one type: the crate's are asked of the query of the type, which is what a body that calls a
    /// method on the type depends on, and not of the index of every type the crate has an impl for.
    pub fn for_each_crate_and_block_for_type(
        db: &'db dyn HirDatabase,
        krate: Crate,
        block: Option<BlockIdLt<'db>>,
        self_ty: &SimplifiedType<'db>,
        name: Option<&Name>,
        for_each: &mut dyn FnMut(&[ImplId]),
    ) {
        let blocks = std::iter::successors(block, |block| block.module(db).block(db));
        for impls in blocks.filter_map(|block| Self::for_block(db, block).as_deref()) {
            for_each(impls.for_self_ty(self_ty));
        }
        crate_inherent_impls_for_type(db, krate, self_ty, name, for_each);
    }
}

#[derive(Debug, PartialEq, SalsaValue)]
struct OneTraitImpls<'db> {
    // SAFETY: necessary due to `SimplifiedType<'db>`.
    // It's safe to retain, as it only contains `SolverDefId<'db>` (which is `SalsaValue`),
    // and no `&'db` references.
    #[salsa_value(unsafe(prove(SolverDefId<'db>: SalsaValue)))]
    non_blanket_impls: FxHashMap<SimplifiedType<'db>, (Box<[ImplId]>, Box<[BuiltinDeriveImplId]>)>,
    blanket_impls: Box<[ImplId]>,
}

#[derive(Default)]
struct OneTraitImplsBuilder<'db> {
    non_blanket_impls: FxHashMap<SimplifiedType<'db>, (Vec<ImplId>, Vec<BuiltinDeriveImplId>)>,
    blanket_impls: Vec<ImplId>,
}

impl<'db> OneTraitImplsBuilder<'db> {
    fn finish(self) -> OneTraitImpls<'db> {
        let mut non_blanket_impls = self
            .non_blanket_impls
            .into_iter()
            .map(|(self_ty, (impls, builtin_derive_impls))| {
                (self_ty, (impls.into_boxed_slice(), builtin_derive_impls.into_boxed_slice()))
            })
            .collect::<FxHashMap<_, _>>();
        non_blanket_impls.shrink_to_fit();
        let blanket_impls = self.blanket_impls.into_boxed_slice();
        OneTraitImpls { non_blanket_impls, blanket_impls }
    }
}

#[derive(Debug, PartialEq, SalsaValue)]
pub struct TraitImpls<'db> {
    map: FxHashMap<TraitId, OneTraitImpls<'db>>,
}

/// The trait impls of a crate, saved with the database as the inherent impls are.
#[salsa::tracked(returns(ref), persist)]
fn trait_impls_for_crate(db: &dyn HirDatabase, krate: Crate) -> Arc<TraitImpls<'_>> {
    let _p = tracing::info_span!("inherent_impls_in_crate_query", ?krate).entered();

    let crate_def_map = crate_def_map(db, krate);
    let result = TraitImpls::collect_def_map(db, crate_def_map);
    Arc::new(result)
}

/// The crates among `krate` and its dependencies that have a trait impl: the ones a search of the impls in scope reads something of. A dependency
/// that has none (one added to the manifest that nothing has been written against) is not among them, and what searched is not asked again
/// for the list it was given; as a query of its own that is saved, what searched depends on this answer and not on the data of each crate.
#[salsa::tracked(returns(ref), persist)]
fn crates_with_trait_impls(db: &dyn HirDatabase, krate: Crate) -> Box<[Crate]> {
    krate.transitive_deps(db).into_iter().filter(|&dep| !trait_impls_for_crate(db, dep).map.is_empty()).collect()
}

/// The trait impls of a crate, in a cell that what reads them reads by key and not as a whole.
///
/// The impls of the crate are one value, and a flip that gates one derive changes it: every query that took one trait for one type out of it was made out of date
/// by that, and ran again to find the same answer (236,000 runs in the contexts of an incremental run of cordial, for 17,000 of them out of date). The cell is a
/// tracked struct that what reads depends on being the crate's and not on what it holds; it reads the impls of one trait for one type by the key of the trait and the
/// type (`salsa::keyed`), and making the cell says which keys are not what they were.
#[salsa::tracked(debug, persist)]
struct TraitImplsCellLt<'db> {
    #[returns(copy)]
    krate: Crate,
    #[tracked]
    #[returns(ref)]
    impls: Arc<TraitImpls<'db>>,
}

/// Have the layers that flips are recorded in put back the fields of the cells of the impls as they put back memos.
#[tracing::instrument(level = "debug", skip(db))]
pub fn keep_impl_cells_over_layers(db: &mut dyn salsa::Database) {
    let kept = <dyn salsa::Database>::keep_fields_over_layers::<TraitImplsCellLt<'static>, (Crate, Arc<TraitImpls<'static>>)>(db)
        && <dyn salsa::Database>::keep_fields_over_layers::<InherentImplsCellLt<'static>, (Crate, InherentImpls<'static>)>(db);
    if !kept {
        tracing::error!(target: "cordial::keyed", "the fields of a cell of impls are not the ones said: a flip writes them back by running the query that made them");
    }
}

#[salsa::tracked(returns(copy), persist)]
fn trait_impls_cell(db: &dyn HirDatabase, krate: Crate) -> TraitImplsCellLt<'_> {
    let impls = Arc::clone(trait_impls_for_crate(db, krate));
    touch_the_impls_that_changed(db, krate, &impls);
    TraitImplsCellLt::new(db, krate, impls)
}

/// What the impls of a crate say of each trait and type, as a number: the keys of the last impls a crate made in this database, to say which are not what they were.
type ImplKey = (TraitId, Option<saved::SavedSimplified>);

/// What the impls of a crate were when they were last made in this database: a number for each (trait, type) and for each trait's blanket impls, and the traits that had any.
#[derive(Default)]
struct PreviousImpls(std::sync::Mutex<FxHashMap<Crate, FxHashMap<ImplKey, u64>>>);

fn impls_by_key(impls: &TraitImpls<'_>) -> FxHashMap<ImplKey, u64> {
    use std::hash::{Hash, Hasher};
    let mut found = FxHashMap::default();
    for (&trait_, one) in &impls.map {
        if !one.blanket_impls.is_empty() {
            let mut hasher = rustc_hash::FxHasher::default();
            one.blanket_impls.hash(&mut hasher);
            found.insert((trait_, None), hasher.finish());
        }
        for (self_ty, (regular, derived)) in &one.non_blanket_impls {
            if let Ok(saved) = saved::SavedSimplified::of::<serde::de::value::Error>(self_ty) {
                let mut hasher = rustc_hash::FxHasher::default();
                regular.hash(&mut hasher);
                derived.hash(&mut hasher);
                found.insert((trait_, Some(saved)), hasher.finish());
            }
        }
    }
    found
}

/// Say which keys of the crate's impls are not what they were when the impls were last made in this database: every key of the crate when they were not made before.
fn touch_the_impls_that_changed(db: &dyn HirDatabase, krate: Crate, impls: &TraitImpls<'_>) {
    let now = impls_by_key(impls);
    let kept = salsa::plumbing::extension::<PreviousImpls, _>(db);
    let before = kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(krate, now.clone());
    let Some(before) = before else {
        tracing::debug!(target: "cordial::keyed", krate = ?krate, "every key of the trait impls of the crate is touched: no impls before them in this database to say what changed");
        salsa::keyed::touch_all(db, salsa::plumbing::AsId::as_id(&krate));
        return;
    };
    let touch = |key: &ImplKey| {
        let id = match key {
            (trait_, None) => impl_key(krate, ImplKeyKind::Blanket(*trait_)),
            (trait_, Some(ty)) => impl_key(krate, ImplKeyKind::TraitType(*trait_, ty)),
        };
        tracing::debug!(target: "cordial::keyed", key = id.as_bits(), krate = ?krate, trait_ = ?key.0, ty = ?key.1, "a key of the trait impls is touched: the impls of a trait for a type are not what they were");
        salsa::keyed::touch(db, id);
    };
    for (key, hash) in &now {
        if before.get(key) != Some(hash) {
            touch(key);
        }
    }
    for key in before.keys().filter(|key| !now.contains_key(*key)) {
        touch(key);
    }
}

/// The impls of a trait that a crate has for a type, read by the key of the trait and the type: what the solver asks, and so what a body that needs them depends on, and
/// not on the index of every trait of the crate, which a flip that gates a derive of another trait changes. A crate that has no impl of the trait is read by the key of the trait alone.
fn impls_of_a_trait_for_a_type<'db>(
    db: &'db dyn HirDatabase,
    krate: Crate,
    trait_: TraitId,
    saved: &saved::SavedSimplified,
    self_ty: &SimplifiedType<'db>,
) -> (&'db [ImplId], &'db [BuiltinDeriveImplId]) {
    let cell = trait_impls_cell(db, krate);
    let scope = salsa::plumbing::AsId::as_id(&krate);
    // Only the key of the trait for the type: whether the crate has an impl of the trait at all is no answer to what asks about one type, and a key of it made every body that
    // asked of any type depend on the crate's having an impl of the trait, which a flip that gates the one derive of it changes.
    let (found, durability) = salsa::keyed::unrecorded(db, || cell.impls(db).for_trait_and_self_ty(trait_, self_ty));
    salsa::keyed::read_of(db, TRAIT_IMPL_KEYS, scope, impl_key(krate, ImplKeyKind::TraitType(trait_, saved)), durability);
    found
}

/// The blanket impls of a trait that a crate has, read by the key of the trait's blanket impls.
fn blanket_impls_of_a_trait<'db>(db: &'db dyn HirDatabase, krate: Crate, trait_: TraitId) -> &'db [ImplId] {
    let cell = trait_impls_cell(db, krate);
    let (found, durability) = salsa::keyed::unrecorded(db, || cell.impls(db).blanket_impls(trait_));
    salsa::keyed::read_of(db, TRAIT_IMPL_KEYS, salsa::plumbing::AsId::as_id(&krate), impl_key(krate, ImplKeyKind::Blanket(trait_)), durability);
    found
}

#[salsa::tracked]
impl<'db> TraitImpls<'db> {
    pub fn for_crate(db: &'db dyn HirDatabase, krate: Crate) -> &'db Arc<TraitImpls<'db>> {
        trait_impls_for_crate(db, krate)
    }

    #[salsa::tracked(returns(as_deref))]
    pub fn for_block(
        db: &'db dyn HirDatabase,
        block: BlockIdLt<'db>,
    ) -> Option<Box<TraitImpls<'db>>> {
        let _p = tracing::info_span!("inherent_impls_in_block_query").entered();

        let block_def_map = block_def_map(db, block);
        let result = Self::collect_def_map(db, block_def_map);
        if result.map.is_empty() { None } else { Some(Box::new(result)) }
    }
}

impl<'db> TraitImpls<'db> {
    fn collect_def_map(db: &'db dyn HirDatabase, def_map: &DefMap) -> Self {
        let lang_items = hir_def::lang_item::lang_items(db, def_map.krate());
        let mut map = FxHashMap::default();
        collect(db, def_map, lang_items, &mut map);
        let mut map = map
            .into_iter()
            .map(|(trait_id, trait_map)| (trait_id, trait_map.finish()))
            .collect::<FxHashMap<_, _>>();
        map.shrink_to_fit();
        return Self { map };

        fn collect<'db>(
            db: &'db dyn HirDatabase,
            def_map: &DefMap,
            lang_items: &LangItems,
            map: &mut FxHashMap<TraitId, OneTraitImplsBuilder<'db>>,
        ) {
            // The impls of each module are read as the key of its impls (see `InherentImpls`).
            for module_id in def_map.module_ids(db) {
                let scope = def_map.scope_impls(db, module_id);
                for impl_id in scope.trait_impls() {
                    let trait_ref = match db.impl_trait(impl_id) {
                        Some(tr) => tr.instantiate_identity().skip_norm_wip(),
                        None => continue,
                    };
                    // Reservation impls should be ignored during trait resolution, so we never need
                    // them during type analysis. See rust-lang/rust#64631 for details.
                    //
                    // FIXME: Reservation impls should be considered during coherence checks. If we are
                    // (ever) to implement coherence checks, this filtering should be done by the trait
                    // solver.
                    if AttrFlags::query(db, impl_id.into())
                        .contains(AttrFlags::RUSTC_RESERVATION_IMPL)
                    {
                        continue;
                    }

                    let self_ty = trait_ref.self_ty();
                    if self_ty_has_error_constructor(self_ty) {
                        // If we see `impl Foo for NoSuchType`, just ignore it.
                        continue;
                    }

                    let interner = DbInterner::new_no_crate(db);
                    let entry = map.entry(trait_ref.def_id.0).or_default();
                    match simplify_type(interner, self_ty, TreatParams::InstantiateWithInfer) {
                        Some(self_ty) => {
                            entry.non_blanket_impls.entry(self_ty).or_default().0.push(impl_id)
                        }
                        None => entry.blanket_impls.push(impl_id),
                    }
                }

                for impl_id in scope.builtin_derive_impls() {
                    let loc = impl_id.loc(db);
                    let Some(trait_id) = loc.trait_.get_id(lang_items) else { continue };
                    let entry = map.entry(trait_id).or_default();
                    let entry = entry
                        .non_blanket_impls
                        .entry(SimplifiedType::Adt(loc.adt.into()))
                        .or_default();
                    entry.1.push(impl_id);
                }

                // To better support custom derives, collect impls in all unnamed const items.
                // const _: () = { ... };
                for konst in scope.unnamed_consts() {
                    let body = Body::of(db, konst.into());
                    for (_, block_def_map) in body.blocks(db) {
                        collect(db, block_def_map, lang_items, map);
                    }
                }
            }
        }
    }

    pub fn blanket_impls(&self, for_trait: TraitId) -> &[ImplId] {
        self.map.get(&for_trait).map(|it| &*it.blanket_impls).unwrap_or_default()
    }

    /// Queries whether `self_ty` has potentially applicable implementations of `trait_`.
    pub fn has_impls_for_trait_and_self_ty(
        &self,
        trait_: TraitId,
        self_ty: &SimplifiedType<'db>,
    ) -> bool {
        self.map.get(&trait_).is_some_and(|trait_impls| {
            trait_impls.non_blanket_impls.contains_key(self_ty)
                || !trait_impls.blanket_impls.is_empty()
        })
    }

    pub fn for_trait_and_self_ty(
        &'db self,
        trait_: TraitId,
        self_ty: &SimplifiedType<'db>,
    ) -> (&'db [ImplId], &'db [BuiltinDeriveImplId]) {
        self.map
            .get(&trait_)
            .and_then(|map| map.non_blanket_impls.get(self_ty))
            .map(|it| (&*it.0, &*it.1))
            .unwrap_or_default()
    }

    pub fn for_trait(
        &self,
        trait_: TraitId,
        mut callback: impl FnMut(Either<&[ImplId], &[BuiltinDeriveImplId]>),
    ) {
        if let Some(impls) = self.map.get(&trait_) {
            callback(Either::Left(&impls.blanket_impls));
            for impls in impls.non_blanket_impls.values() {
                callback(Either::Left(&impls.0));
                callback(Either::Right(&impls.1));
            }
        }
    }

    pub fn for_self_ty(
        &self,
        self_ty: &SimplifiedType<'db>,
        mut callback: impl FnMut(Either<&[ImplId], &[BuiltinDeriveImplId]>),
    ) {
        for for_trait in self.map.values() {
            if let Some(for_ty) = for_trait.non_blanket_impls.get(self_ty) {
                callback(Either::Left(&for_ty.0));
                callback(Either::Right(&for_ty.1));
            }
        }
    }

    /// The blanket impls of `trait_` of the crate, its dependencies and the blocks, one persisted answer for each crate.
    pub fn for_each_blanket_impls<R: VisitorResult>(
        db: &'db dyn HirDatabase,
        krate: Crate,
        block: Option<BlockIdLt<'db>>,
        trait_: TraitId,
        for_each: &mut dyn FnMut(&[ImplId]) -> R,
    ) -> R {
        let blocks = std::iter::successors(block, |block| block.module(db).block(db));
        for impl_ in blocks.filter_map(|block| Self::for_block(db, block)) {
            try_visit!(for_each(impl_.blanket_impls(trait_)));
        }
        for &dep in crates_with_trait_impls(db, krate) {
            if impls_are_asked_by_key(db, dep) {
                try_visit!(for_each(blanket_impls_of_a_trait(db, dep, trait_)));
            } else {
                try_visit!(for_each(Self::for_crate(db, dep).blanket_impls(trait_)));
            }
        }
        R::output()
    }

    /// The impls of `trait_` for `self_ty` of the crate, its dependencies and the blocks of the trait and of the type. The crates' are one persisted answer
    /// for each crate, so that what asks depends on the impls of that trait for that type and not on every impl the crate has.
    pub fn for_each_trait_and_type<R: VisitorResult>(
        db: &'db dyn HirDatabase,
        krate: Crate,
        type_block: Option<BlockIdLt<'db>>,
        trait_block: Option<BlockIdLt<'db>>,
        trait_: TraitId,
        self_ty: &SimplifiedType<'db>,
        for_each: &mut dyn FnMut(&[ImplId], &[BuiltinDeriveImplId]) -> R,
    ) -> R {
        let saved = saved::SavedSimplified::of::<serde::de::value::Error>(self_ty).ok();
        for &dep in crates_with_trait_impls(db, krate) {
            match &saved {
                Some(ty) if impls_are_asked_by_key(db, dep) => {
                    let (regular, derived) = impls_of_a_trait_for_a_type(db, dep, trait_, ty, self_ty);
                    try_visit!(for_each(regular, derived));
                }
                _ => {
                    let (regular, derived) = Self::for_crate(db, dep).for_trait_and_self_ty(trait_, self_ty);
                    try_visit!(for_each(regular, derived));
                }
            }
        }

        // We must not provide duplicate impls to the solver. Therefore we work with the following strategy:
        // start from each block, and walk ancestors until you meet the other block. If they never meet,
        // that means there can't be duplicate impls; if they meet, we stop the search of the deeper block.
        // This breaks when they are equal (both will stop immediately), therefore we handle this case
        // specifically.
        let blocks_iter = |block: Option<BlockIdLt<'db>>| {
            std::iter::successors(block, |block| block.module(db).block(db))
        };
        let for_each_block = |current_block: Option<BlockIdLt<'db>>,
                              other_block: Option<BlockIdLt<'db>>| {
            blocks_iter(current_block)
                .take_while(move |&block| {
                    other_block.is_none_or(|other_block| other_block != block)
                })
                .filter_map(move |block| TraitImpls::for_block(db, block))
        };
        if trait_block == type_block {
            for impl_ in
                blocks_iter(trait_block).filter_map(|block| TraitImpls::for_block(db, block))
            {
                let (regular, derived) = impl_.for_trait_and_self_ty(trait_, self_ty);
                try_visit!(for_each(regular, derived));
            }
        } else {
            for impl_ in for_each_block(trait_block, type_block) {
                let (regular, derived) = impl_.for_trait_and_self_ty(trait_, self_ty);
                try_visit!(for_each(regular, derived));
            }
            for impl_ in for_each_block(type_block, trait_block) {
                let (regular, derived) = impl_.for_trait_and_self_ty(trait_, self_ty);
                try_visit!(for_each(regular, derived));
            }
        }
        R::output()
    }
}

fn self_ty_has_error_constructor<'db>(mut self_ty: Ty<'db>) -> bool {
    if !self_ty.references_non_lt_error() {
        return false;
    }

    loop {
        self_ty = match self_ty.kind() {
            TyKind::Error(_) => return true,
            TyKind::Ref(_, inner, _)
            | TyKind::RawPtr(inner, _)
            | TyKind::Array(inner, _)
            | TyKind::Slice(inner)
            | TyKind::Pat(inner, _) => inner,
            TyKind::UnsafeBinder(inner) => inner.skip_binder(),
            _ => return false,
        };
    }
}

/// Take what the cells of a state that has just been restored hold of the impls of each crate, so that the first cell made of a crate in this process says which keys changed
/// against them and not that every key has: a process that was restored has the cells and nothing that remembers the impls they were made from (see `seed_previous_maps_from_cells`
/// in the definition maps). Called once, after the state is restored and before anything is written.
pub fn seed_previous_impls_from_cells(db: &dyn HirDatabase) {
    use salsa::plumbing::FromId as _;
    let mut trait_cells = 0u64;
    let kept = salsa::plumbing::extension::<PreviousImpls, _>(db);
    for id in salsa::plumbing::live_struct_ids(db, "TraitImplsCellLt") {
        let cell = TraitImplsCellLt::from_id(id);
        // What the state says is not what the cell being made reads: nothing here is a dependency of it.
        let ((krate, impls), _) = salsa::keyed::unrecorded(db, || (cell.krate(db), Arc::clone(cell.impls(db))));
        kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(krate).or_insert_with(|| impls_by_key(&impls));
        trait_cells += 1;
    }
    let mut inherent_cells = 0u64;
    let kept = salsa::plumbing::extension::<PreviousInherent, _>(db);
    for id in salsa::plumbing::live_struct_ids(db, "InherentImplsCellLt") {
        let cell = InherentImplsCellLt::from_id(id);
        let ((krate, summaries), _) = salsa::keyed::unrecorded(db, || (cell.krate(db), inherent_summaries(db, cell.impls(db))));
        kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(krate).or_insert(summaries);
        inherent_cells += 1;
    }
    tracing::info!(
        target: "cordial::keyed",
        trait_cells,
        inherent_cells,
        "the impls the cells of a restored state hold, taken before the first cell is made in this process"
    );
}
