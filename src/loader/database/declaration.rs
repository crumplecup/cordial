//! Whether the definition map, as it is now, declares an item.
//!
//! An interned item id can survive the cfg that declared it. Its module and block ids are tracked
//! outputs in the fork and may have been deleted. Establish slot existence and current crate
//! membership before consulting a definition map. A retained map can still describe an old workspace.

use ra_ap_hir_def::{
    BlockId, EnumId, ExternBlockId, FunctionId, ImplId, ItemContainerId, ModuleDefId, ModuleId,
    TraitId,
};
use ra_ap_hir_expand::name::Name;
use ra_ap_ide_db::base_db::{Crate, SourceDatabase};
use salsa::Existence;
use salsa::plumbing::AsId;
use std::collections::HashSet;
use std::sync::Arc;

/// Whether an item is declared by the definition map now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declaration {
    Declared,
    Absent(Absence),
}

/// Why an item is not declared by the definition map now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Absence {
    /// The map has no such module, or has it and it does not declare the item: a cfg that is not set no longer
    /// declares it.
    NotDeclared,
    /// The block expression the item, or the module it is in, is of no longer exists: the body that made it was
    /// made again without it, or forgotten.
    BlockGone(Existence),
    /// The tracked block remains allocated, but its source no longer declares it.
    BlockSourceGone,
    /// The retained module belongs to a crate outside the current graph and tool roots.
    InactiveCrate,
}

impl Declaration {
    /// Whether the item is declared.
    pub fn is_declared(self) -> bool {
        self == Self::Declared
    }
}

/// A module allocated in this database whose crate is still registered in the current load.
///
/// This borrow proves ownership and slot existence, not readable source or declaration membership.
/// It is neither persisted nor constructible from a saved native id without checking it again.
struct CurrentModule<'db> {
    db: &'db dyn SourceDatabase,
    module: ModuleId,
}

impl<'db> CurrentModule<'db> {
    fn of(db: &'db dyn SourceDatabase, module: ModuleId) -> Result<Self, Absence> {
        if salsa::Database::existence(db, module.as_id()) != Existence::Exists {
            return Err(Absence::NotDeclared);
        }
        if !crate_is_current(db, module.krate(db)) {
            return Err(Absence::InactiveCrate);
        }
        Ok(Self { db, module })
    }

    fn block(&self) -> Option<BlockId> {
        self.module.block(self.db).map(|block| block.to_static())
    }

    fn declared_in(self) -> Option<Arc<DeclaredIn>> {
        let key = self.crate_locator()?;
        let (module, declarations) = module_declares(self.db, key).as_ref()?;
        // A locator can resolve to a new generation at the same path. It must not certify the
        // retained native handle merely because a replacement module has the same name.
        (*module == self.module).then(|| Arc::clone(declarations))
    }

    fn crate_locator(&self) -> Option<CrateModuleKey<'db>> {
        let krate = self.module.krate(self.db);
        let mut module = Self {
            db: self.db,
            module: self.module,
        };
        let mut path = Vec::new();
        loop {
            // Body-local modules use block membership, never a persisted crate-scope query.
            if module.block().is_some() {
                return None;
            }
            let Some(parent) = module.module.containing_module_inside_def_map(self.db) else {
                break;
            };
            path.push(module.module.name(self.db)?);
            module = Self::of(self.db, parent.to_static()).ok()?;
        }
        path.reverse();
        Some(CrateModuleKey::new(self.db, krate, path))
    }
}

/// Keep whole-graph changes behind a persisted bool cutoff for each retained crate. Adding an
/// unrelated crate must not invalidate every function that asks whether its module is current.
#[salsa::tracked(returns(copy), persist)]
fn crate_is_current(db: &dyn SourceDatabase, krate: Crate) -> bool {
    ra_ap_ide_db::base_db::all_crates(db).contains(&krate)
}

/// Whether `block` still exists, before anything of it is read, and the modules it is in up to the crate's.
fn block_exists(db: &dyn SourceDatabase, block: BlockId) -> Result<(), Absence> {
    match salsa::Database::existence(db, block.as_id()) {
        Existence::Exists => {}
        gone => return Err(Absence::BlockGone(gone)),
    }
    let parent = CurrentModule::of(db, block.module(db).to_static())?;
    match parent.block() {
        Some(outer) => block_exists(db, outer),
        None if parent.declared_in().is_some() => Ok(()),
        None => Err(Absence::NotDeclared),
    }?;
    // Slot existence does not establish source membership: settling retained
    // block memos can precede rerunning the body that would retire this output.
    let ast_id = block.ast_id(db);
    if ast_id
        .file_id
        .ast_id_map(db)
        .contains_erased(ast_id.value.erase())
    {
        Ok(())
    } else {
        Err(Absence::BlockSourceGone)
    }
}

/// Whether the map of the block can be asked for: the block exists, and the module it is in, up to the crate's, is in
/// the crate's map.
pub fn block_declaration(db: &dyn SourceDatabase, block: BlockId) -> Declaration {
    match block_exists(db, block) {
        Ok(()) => Declaration::Declared,
        Err(absence) => Declaration::Absent(absence),
    }
}

/// What the scope of a module of a finished map declares, as sets, or `None` when the crate's map has no such module.
///
/// Asking whether one item is declared must not be reading all of the scope: a reader of the scope is out of date when
/// any name is added to it, and what asks about one function would run again for each one. The answer to each item is
/// a query of its own (below) that reads these sets and is a `bool`, which is the same after a name is added, so what
/// read it is not run again.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct DeclaredIn {
    #[serde(serialize_with = "set_in_order")]
    declarations: HashSet<ModuleDefId>,
    #[serde(serialize_with = "set_in_order")]
    impls: HashSet<ImplId>,
    #[serde(serialize_with = "set_in_order")]
    extern_blocks: HashSet<ExternBlockId>,
}

/// A crate-level module's logical address within this persisted database, with no deletable
/// tracked id in the memo key.
///
/// This locator survives removal. Resolving it produces either a current map entry or absence;
/// it is not evidence that an old native module at this address is still declared.
#[salsa::interned(revisions = usize::MAX, persist)]
struct CrateModuleKey<'db> {
    krate: Crate,
    #[returns(ref)]
    path: Vec<Name>,
}

/// Persisted, as the queries that read it are: a query that is not persisted is replaced, in the saved memos of what read it,
/// by the persisted inputs it read, and these would then be found out of date by any change to the module's data, which
/// is what this exists to stop.
#[salsa::tracked(returns(ref), persist)]
fn module_declares<'db>(
    db: &'db dyn SourceDatabase,
    key: CrateModuleKey<'db>,
) -> Option<(ModuleId, Arc<DeclaredIn>)> {
    let krate = *key.krate(db);
    if !crate_is_current(db, krate) {
        return None;
    }
    let map = ra_ap_hir_def::nameres::crate_def_map(db, krate);
    let mut module = map.root;
    for name in key.path(db) {
        module = *map.modules.get(&module)?.children.get(name)?;
    }
    let scope = &map.modules.get(&module)?.scope;
    Some((
        module,
        Arc::new(DeclaredIn {
            declarations: scope.declarations().collect(),
            impls: scope.impls().collect(),
            extern_blocks: scope.extern_blocks().collect(),
        }),
    ))
}

/// The module a function's declaring scope is of, and what that scope must hold for the function to be declared.
fn container_scope(db: &dyn SourceDatabase, function: FunctionId) -> (ModuleId, Wanted) {
    match function.loc(db).container {
        ItemContainerId::ModuleId(module) => (
            module,
            Wanted::Declaration(ModuleDefId::FunctionId(function)),
        ),
        ItemContainerId::ImplId(implementation) => (
            implementation.loc(db).container,
            Wanted::Impl(implementation),
        ),
        ItemContainerId::TraitId(declared_trait) => (
            declared_trait.loc(db).container,
            Wanted::Declaration(ModuleDefId::TraitId(declared_trait)),
        ),
        ItemContainerId::ExternBlockId(block) => {
            (block.loc(db).container, Wanted::ExternBlock(block))
        }
    }
}

/// What a scope has to have for an item to be declared by it.
enum Wanted {
    Declaration(ModuleDefId),
    Impl(ImplId),
    ExternBlock(ExternBlockId),
}

impl Wanted {
    fn in_(&self, declared: &DeclaredIn) -> bool {
        match self {
            Self::Declaration(def) => declared.declarations.contains(def),
            Self::Impl(implementation) => declared.impls.contains(implementation),
            Self::ExternBlock(block) => declared.extern_blocks.contains(block),
        }
    }
}

/// Whether the module's scope has what is wanted. A query of the item, so that what asks is out of date when the answer
/// changes and not when the scope does. They are persisted: a restored run compares what they say now to what they said
/// when they were saved, and a query that was not saved has nothing to be the same as, so it reads as changed.
fn scope_has(db: &dyn SourceDatabase, module: ModuleId, wanted: &Wanted) -> bool {
    CurrentModule::of(db, module)
        .ok()
        .and_then(CurrentModule::declared_in)
        .is_some_and(|declared| wanted.in_(&declared))
}

#[salsa::tracked(returns(copy), persist)]
fn function_in_scope(db: &dyn SourceDatabase, function: FunctionId) -> bool {
    let (module, wanted) = container_scope(db, function);
    scope_has(db, module, &wanted)
}

#[salsa::tracked(returns(copy), persist)]
fn impl_in_scope(db: &dyn SourceDatabase, implementation: ImplId) -> bool {
    scope_has(
        db,
        implementation.loc(db).container,
        &Wanted::Impl(implementation),
    )
}

#[salsa::tracked(returns(copy), persist)]
fn trait_in_scope(db: &dyn SourceDatabase, declared_trait: TraitId) -> bool {
    scope_has(
        db,
        declared_trait.loc(db).container,
        &Wanted::Declaration(ModuleDefId::TraitId(declared_trait)),
    )
}

#[salsa::tracked(returns(copy), persist)]
fn enum_in_scope(db: &dyn SourceDatabase, declared_enum: EnumId) -> bool {
    scope_has(
        db,
        declared_enum.loc(db).container,
        &Wanted::Declaration(ModuleDefId::AdtId(ra_ap_hir_def::AdtId::EnumId(
            declared_enum,
        ))),
    )
}

/// Whether the module that an item is written in is in the definition map now (or is of a block that exists): an item that is not declared in a module that is, is made of
/// what that module has, and what asks about it asks the map that has the module; one in a module that is not is asked against a map that does not have it.
fn module_in_force(db: &dyn SourceDatabase, module: ModuleId) -> bool {
    let Ok(module) = CurrentModule::of(db, module) else {
        return false;
    };
    match module.block() {
        Some(block) => block_exists(db, block).is_ok(),
        None => module.declared_in().is_some(),
    }
}

/// Whether the definition map has the module the impl is written in.
pub fn impl_module_in_force(db: &dyn SourceDatabase, implementation: ImplId) -> bool {
    module_in_force(db, implementation.loc(db).container)
}

/// Whether the definition map has the module the trait is written in.
pub fn trait_module_in_force(db: &dyn SourceDatabase, declared_trait: TraitId) -> bool {
    module_in_force(db, declared_trait.loc(db).container)
}

/// Whether the definition map has the module the enum is written in.
pub fn enum_module_in_force(db: &dyn SourceDatabase, declared_enum: EnumId) -> bool {
    module_in_force(db, declared_enum.loc(db).container)
}

/// Whether the definition map declares the impl.
pub fn impl_declaration(db: &dyn SourceDatabase, implementation: ImplId) -> Declaration {
    declaration_of(db, implementation.loc(db).container, || {
        impl_in_scope(db, implementation)
    })
}

/// Whether the definition map declares the trait.
pub fn trait_declaration(db: &dyn SourceDatabase, declared_trait: TraitId) -> Declaration {
    declaration_of(db, declared_trait.loc(db).container, || {
        trait_in_scope(db, declared_trait)
    })
}

/// Whether the definition map declares the enum.
pub fn enum_declaration(db: &dyn SourceDatabase, declared_enum: EnumId) -> Declaration {
    declaration_of(db, declared_enum.loc(db).container, || {
        enum_in_scope(db, declared_enum)
    })
}

/// Whether the definition map declares `function`.
pub fn function_declaration(db: &dyn SourceDatabase, function: FunctionId) -> Declaration {
    let (module, _) = container_scope(db, function);
    declaration_of(db, module, || function_in_scope(db, function))
}

/// Whether an item in `module` is declared. A module of a block is not asked for its scope: its scope is made by the
/// block's map, which asking would run, and whether the block exists is not data a query can read, so it is said here.
fn declaration_of(
    db: &dyn SourceDatabase,
    module: ModuleId,
    in_scope: impl FnOnce() -> bool,
) -> Declaration {
    let module = match CurrentModule::of(db, module) {
        Ok(module) => module,
        Err(absence) => return Declaration::Absent(absence),
    };
    if let Some(block) = module.block() {
        return match block_exists(db, block) {
            Ok(()) => Declaration::Declared,
            Err(absence) => Declaration::Absent(absence),
        };
    }
    if in_scope() {
        Declaration::Declared
    } else {
        Declaration::Absent(Absence::NotDeclared)
    }
}

/// Makes the definition map of `block` (or finds it made), for what must have run before it is read. A block in a
/// module the crate's map does not have is not asked: its map is made by looking that module up in the crate's.
pub fn settle_block_map(db: &dyn SourceDatabase, block: ra_ap_hir_def::BlockId) {
    if block_declaration(db, block).is_declared() {
        let ast_id = block.ast_id(db);
        tracing::debug!(
            target: "cordial::settle",
            block = ?block,
            in_macro_file = ast_id.file_id.is_macro(),
            module = ?block.module(db),
            "the map of a block is made"
        );
        let _ = ra_ap_hir_def::nameres::block_def_map(db, block.to_db(db));
    }
}

/// Whether the current map still declares a function held by a saved Cordial query.
pub(super) fn function_is_declared(
    db: &dyn ra_ap_hir_ty::db::HirDatabase,
    function: ra_ap_hir::Function,
) -> bool {
    match ra_ap_hir_def::FunctionId::try_from(function) {
        Ok(id) => function_declaration(db, id).is_declared(),
        // Synthesized derive methods have no source function id.
        Err(()) => function.is_written(db),
    }
}

/// Encode equal declaration sets in the same order for persisted memo comparisons.
fn set_in_order<T, S>(set: &HashSet<T>, serializer: S) -> Result<S::Ok, S::Error>
where
    T: serde::Serialize,
    S: serde::Serializer,
{
    use serde::ser::Error as _;
    let mut elements = set
        .iter()
        .map(|element| rmp_serde::to_vec(element).map(|encoded| (encoded, element)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(S::Error::custom)?;
    elements.sort_by(|(one, _), (other, _)| one.cmp(other));
    serializer.collect_seq(elements.into_iter().map(|(_, element)| element))
}
