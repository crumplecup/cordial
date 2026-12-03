//! This module implements import-resolution/macro expansion algorithm.
//!
//! The result of this module is `DefMap`: a data structure which contains:
//!
//!   * a tree of modules for the crate
//!   * for each module, a set of items visible in the module (directly declared
//!     or imported)
//!
//! Note that `DefMap` contains fully macro expanded code.
//!
//! Computing `DefMap` can be partitioned into several logically
//! independent "phases". The phases are mutually recursive though, there's no
//! strict ordering.
//!
//! ## Collecting RawItems
//!
//! This happens in the `raw` module, which parses a single source file into a
//! set of top-level items. Nested imports are desugared to flat imports in this
//! phase. Macro calls are represented as a triple of `(Path, Option<Name>,
//! TokenTree)`.
//!
//! ## Collecting Modules
//!
//! This happens in the `collector` module. In this phase, we recursively walk
//! tree of modules, collect raw items from submodules, populate module scopes
//! with defined items (so, we assign item ids in this phase) and record the set
//! of unresolved imports and macros.
//!
//! While we walk tree of modules, we also record macro_rules definitions and
//! expand calls to macro_rules defined macros.
//!
//! ## Resolving Imports
//!
//! We maintain a list of currently unresolved imports. On every iteration, we
//! try to resolve some imports from this list. If the import is resolved, we
//! record it, by adding an item to current module scope and, if necessary, by
//! recursively populating glob imports.
//!
//! ## Resolving Macros
//!
//! macro_rules from the same crate use a global mutable namespace. We expand
//! them immediately, when we collect modules.
//!
//! Macros from other crates (including proc-macros) can be used with
//! `foo::bar!` syntax. We handle them similarly to imports. There's a list of
//! unexpanded macros. On every iteration, we try to resolve each macro call
//! path and, upon success, we run macro expansion and "collect module" phase on
//! the result

pub mod assoc;
pub mod attr_resolution;
mod collector;
pub mod diagnostics;
mod mod_resolution;
mod path_resolution;
pub mod proc_macro;
mod previous;
pub use previous::{
    FlippedMap, OrdinaryModules, begin_flip_pass, capture_flipped_map, capture_flipped_maps, end_flip_pass, export_flipped_maps, import_flipped_maps, install_flipped_map, install_flipped_maps,
    ordinary_modules,
};
pub mod shared;
pub mod stable;

#[cfg(test)]
mod tests;

use std::ops::{Deref, DerefMut, Index, IndexMut};

use base_db::{Crate, SourceDatabase};
use either::Either;
use hir_expand::{
    EditionedFileId, ErasedAstId, HirFileId, InFile, MacroCallId, mod_path::ModPath, name::Name,
    proc_macro::ProcMacroKind,
};
use intern::{Symbol, sym};
use itertools::Itertools;
use rustc_hash::FxHashMap;
use salsa::plumbing::{AsId, FromId};
use span::{Edition, FileAstId, FileId, ROOT_ERASED_FILE_AST_ID};
use stdx::format_to;
use syntax::{AstNode, SmolStr, SyntaxNode, ToSmolStr, ast};
use triomphe::Arc;
use tt::TextRange;

use crate::{
    AstId, BlockId, BlockIdLt, BuiltinDeriveImplId, ExternCrateId, FunctionId, FxIndexMap, Lookup,
    MacroCallStyles, MacroExpander, MacroId, ModuleId, ModuleIdLt, ProcMacroId, UseId,
    item_scope::{BuiltinShadowMode, ItemScope},
    item_tree::{FileItemTreeKey, TreeId},
    nameres::{diagnostics::DefDiagnostic, path_resolution::ResolveMode},
    per_ns::PerNs,
    unstable_features::UnstableFeatures,
    visibility::{Visibility, VisibilityExplicitness},
};

pub use self::path_resolution::ResolvePathResultPrefixInfo;

#[cfg(test)]
thread_local! {
    /// HACK: In order to test builtin derive expansion, we gate their fast path with this atomic when cfg(test).
    pub(crate) static ENABLE_BUILTIN_DERIVE_FAST_PATH: std::cell::Cell<bool> =
        const { std::cell::Cell::new(true) };
}

#[inline]
#[cfg(test)]
fn enable_builtin_derive_fast_path() -> bool {
    ENABLE_BUILTIN_DERIVE_FAST_PATH.get()
}

#[inline(always)]
#[cfg(not(test))]
fn enable_builtin_derive_fast_path() -> bool {
    true
}

const PREDEFINED_TOOLS: &[SmolStr] = &[
    SmolStr::new_static("clippy"),
    SmolStr::new_static("rustfmt"),
    SmolStr::new_static("diagnostic"),
    SmolStr::new_static("miri"),
    SmolStr::new_static("rust_analyzer"),
];

/// Parts of the def map that are only needed when analyzing code in the same crate.
///
/// There are some data in the def map (e.g. extern prelude) that is only needed when analyzing
/// things in the same crate (and maybe in the IDE layer), e.g. the extern prelude. If we put
/// it in the DefMap dependant DefMaps will be invalidated when they change (e.g. when we add
/// a dependency to the crate). Instead we split them out of the DefMap into a LocalDefMap struct.
/// `crate_local_def_map()` returns both, and `crate_def_map()` returns only the external-relevant
/// DefMap.
#[derive(Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct LocalDefMap {
    // FIXME: There are probably some other things that could be here, but this is less severe and you
    // need to be careful with things that block def maps also have.
    /// The extern prelude which contains all root modules of external crates that are in scope.
    extern_prelude: FxIndexMap<Name, (ModuleId, Option<ExternCrateId>)>,
    /// The crate whose extern prelude this stands for, when it is what a reader of the crate holds and not the map that is being made of it: a
    /// reader of one name depends on that name (see [`extern_prelude_lookup`]), and not on every dependency the crate has, which a dependency
    /// added to the manifest changes.
    krate: Option<Crate>,
}

impl std::hash::Hash for LocalDefMap {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let LocalDefMap { extern_prelude, krate } = self;
        krate.hash(state);
        extern_prelude.len().hash(state);
        for (name, (crate_root, extern_crate)) in extern_prelude {
            name.hash(state);
            crate_root.hash(state);
            extern_crate.hash(state);
        }
    }
}

impl LocalDefMap {
    pub(crate) const EMPTY: &Self =
        &Self { extern_prelude: FxIndexMap::with_hasher(rustc_hash::FxBuildHasher), krate: None };

    fn shrink_to_fit(&mut self) {
        let Self { extern_prelude, krate: _ } = self;
        extern_prelude.shrink_to_fit();
    }

    /// What `name` is in the extern prelude. A reader that holds a crate's map asks the query for the name, and so depends on that name's entry.
    pub(crate) fn extern_prelude_entry(
        &self,
        db: &dyn SourceDatabase,
        name: &Name,
    ) -> Option<(ModuleId, Option<ExternCrateId>)> {
        match self.krate {
            Some(krate) => extern_prelude_lookup(db, ExternKey::new(db, krate, name.clone())),
            None => self.extern_prelude.get(name).copied(),
        }
    }

    /// Every name of the extern prelude, which what asks depends on as a whole.
    pub(crate) fn extern_prelude<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
    ) -> impl DoubleEndedIterator<Item = (&'a Name, (ModuleId, Option<ExternCrateId>))> + 'a {
        let names = match self.krate {
            Some(krate) => crate_extern_prelude(db, krate),
            None => &self.extern_prelude,
        };
        names.iter().map(|(name, &def)| (name, def))
    }
}

/// A crate and a name of its extern prelude, for the query that says what the name is there.
#[salsa::interned(debug, revisions = usize::MAX, persist)]
pub struct ExternKey {
    #[returns(copy)]
    pub krate: Crate,
    #[returns(ref)]
    pub name: Name,
}

/// What `name` is in the extern prelude of the crate: the one thing of the prelude that a reader of the name depends on. A dependency added
/// to the crate changes the prelude, and runs again what asked about it, which is the names of it that it asked about.
#[salsa::tracked(returns(copy), persist)]
fn extern_prelude_lookup<'db>(db: &'db dyn SourceDatabase, key: ExternKey<'db>) -> Option<(ModuleId, Option<ExternCrateId>)> {
    crate_extern_prelude(db, key.krate(db)).get(key.name(db)).copied()
}

/// The extern prelude of a crate, as a query of its own: what reads one name of it (or all of them) depends on this answer, which is what it was when an edit changed
/// the crate's map and not its dependencies, and not on the map, which every edit changes.
#[salsa::tracked(returns(ref), persist)]
fn crate_extern_prelude(db: &dyn SourceDatabase, krate: Crate) -> FxIndexMap<Name, (ModuleId, Option<ExternCrateId>)> {
    crate_local_def_map(db, krate).local.extern_prelude.clone()
}

/// Contains the results of (early) name resolution.
///
/// A `DefMap` stores the module tree and the definitions that are in scope in every module after
/// item-level macros have been expanded.
///
/// Every crate has a primary `DefMap` whose root is the crate's main file (`main.rs`/`lib.rs`),
/// computed by the `crate_def_map` query. Additionally, every block expression introduces the
/// opportunity to write arbitrary item and module hierarchies, and thus gets its own `DefMap` that
/// is computed by the `block_def_map` query.
#[derive(Debug, Eq, serde::Serialize, serde::Deserialize)]
pub struct DefMap {
    /// The crate this `DefMap` belongs to.
    krate: Crate,
    /// When this is a block def map, this will hold the block id of the block and module that
    /// contains this block.
    block: Option<BlockInfo>,
    pub root: ModuleId,
    /// The modules and their data declared in this crate.
    modules: ModulesMap,
    /// The modules of a finished block's map, a cell each: empty while the collector builds, and then `modules` is.
    /// A crate's map does not hold its cells (`frozen`): they are what `crate_module_cells` says, so that a map
    /// that gains a module is the map it was, and what reads it does not run again for that.
    cells: FxIndexMap<ModuleId, ModuleCell>,
    /// Whether the map is a crate's and finished, and its modules are cells that `crate_module_cell` finds.
    frozen: bool,
    /// What a finished crate's map says of the crate's attributes and preludes, a field each (see `CrateFactsLt`);
    /// those of `data` and the preludes are not in the map then, but the edition, which no cfg changes.
    facts: Option<CrateFacts>,
    /// The prelude module for this crate. This either comes from an import
    /// marked with the `prelude_import` attribute, or (in the normal case) from
    /// a dependency (`std` or `core`).
    /// The prelude is empty for non-block DefMaps (unless `#[prelude_import]` was used,
    /// but that attribute is nightly and when used in a block, it affects resolution globally
    /// so we aren't handling this correctly anyways).
    prelude: Option<(ModuleId, Option<UseId>)>,
    /// `macro_use` prelude that contains macros from `#[macro_use]`'d external crates. Note that
    /// this contains all kinds of macro, not just `macro_rules!` macro.
    /// ExternCrateId being None implies it being imported from the general prelude import.
    macro_use_prelude: FxHashMap<Name, (MacroId, Option<ExternCrateId>)>,

    /// Tracks which custom derives are in scope for an item, to allow resolution of derive helper
    /// attributes.
    // FIXME: Figure out a better way for the IDE layer to resolve these?
    derive_helpers_in_scope:
        FxHashMap<AstId<ast::Item>, Vec<(Name, MacroId, Either<MacroCallId, BuiltinDeriveImplId>)>>,
    /// A mapping from [`hir_expand::MacroDefId`] to [`crate::MacroId`].
    pub macro_def_to_macro_id: FxHashMap<ErasedAstId, MacroId>,

    /// The diagnostics that need to be emitted for this crate, while the collector builds; then `diagnostics_cell` has them.
    diagnostics: Vec<DefDiagnostic>,
    diagnostics_cell: Option<DiagnosticsCell>,

    /// The crate data that is shared between a crate's def map and all its block def maps.
    data: Arc<DefMapCrateData>,
}

/// Data that belongs to a crate which is shared between a crate's def map and all its block def maps.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DefMapCrateData {
    /// Side table for resolving derive helpers.
    exported_derives: FxHashMap<MacroId, Box<[Name]>>,
    fn_proc_macro_mapping: FxHashMap<FunctionId, ProcMacroId>,
    fn_proc_macro_mapping_back: FxHashMap<ProcMacroId, FunctionId>,

    /// Custom tool modules registered with `#![register_tool]`.
    registered_tools: Vec<Symbol>,
    /// Unstable features of Rust enabled with `#![feature(A, B)]`.
    unstable_features: UnstableFeatures,
    /// `#[rustc_coherence_is_core]`
    rustc_coherence_is_core: bool,
    no_core: bool,
    no_std: bool,

    edition: Edition,
    recursion_limit: Option<u32>,
}

impl DefMapCrateData {
    fn new(edition: Edition) -> Self {
        Self {
            exported_derives: FxHashMap::default(),
            fn_proc_macro_mapping: FxHashMap::default(),
            fn_proc_macro_mapping_back: FxHashMap::default(),
            registered_tools: PREDEFINED_TOOLS.iter().map(|it| Symbol::intern(it)).collect(),
            unstable_features: UnstableFeatures::default(),
            rustc_coherence_is_core: false,
            no_core: false,
            no_std: false,
            edition,
            recursion_limit: None,
        }
    }

    fn shrink_to_fit(&mut self) {
        let Self {
            exported_derives,
            fn_proc_macro_mapping,
            fn_proc_macro_mapping_back,
            registered_tools,
            unstable_features,
            rustc_coherence_is_core: _,
            no_core: _,
            no_std: _,
            edition: _,
            recursion_limit: _,
        } = self;
        exported_derives.shrink_to_fit();
        fn_proc_macro_mapping.shrink_to_fit();
        fn_proc_macro_mapping_back.shrink_to_fit();
        registered_tools.shrink_to_fit();
        unstable_features.shrink_to_fit();
    }
}

/// For `DefMap`s computed for a block expression, this stores its location in the parent map.
#[derive(Debug, PartialEq, Eq, Clone, Copy, serde::Serialize, serde::Deserialize)]
struct BlockInfo {
    /// The `BlockId` this `DefMap` was created from.
    block: BlockId,
    /// The containing module.
    parent: ModuleId,
}

/// A crate said by its name and its number in both bases, so that a line of the log names it: a
/// bare `Crate(Id(3c1f))` is a number to look up elsewhere, in a base the tables do not print.
fn crate_label(krate: Crate) -> String {
    salsa::with_attached_database(|db| {
        use salsa::plumbing::AsId;
        let bits = krate.as_id().as_bits();
        let name = krate
            .display_name(db)
            .as_ref()
            .map_or_else(|| "(unnamed)".to_owned(), ToString::to_string);
        format!("{name} (crate {bits} = {bits:#x})")
    })
    .unwrap_or_else(|| "(no database attached)".to_owned())
}

impl DefMap {
    /// Say, when asked for by the `cordial::whole_module` target, that the modules of a workspace crate's map are
    /// enumerated: each is read as a whole, so what enumerates them is made again when any name in any of them changes.
    fn say_the_modules_are_read(db: &dyn SourceDatabase, krate: Crate, caller: &std::panic::Location<'_>) {
        if !tracing::enabled!(target: "cordial::whole_module", tracing::Level::DEBUG)
            || !matches!(krate.origin(db), base_db::CrateOrigin::Local { .. })
        {
            return;
        }
        let Some(stack) = salsa::Backtrace::capture().map(|stack| stack.to_string()) else {
            return;
        };
        tracing::debug!(
            target: "cordial::whole_module",
            krate = ?krate,
            caller = %caller,
            queries = %stack.lines().take(4).collect::<Vec<_>>().join(" | "),
            "the modules of a crate are enumerated, each read as a whole"
        );
    }

    /// Where a module comes from. A reader of it depends on that and not on what the module holds: the cell has the origin
    /// as a field of its own, which a name added to the module does not change.
    pub fn module_origin(&self, db: &dyn SourceDatabase, id: ModuleIdLt<'_>) -> ModuleOrigin {
        let id = unsafe { id.to_static() };
        if self.frozen && self.block.is_none() && let Some(cell) = self.cell_of(db, id) {
            previous::note_read(self.krate, id);
            return cell.origin(db);
        }
        self.module_data(db, id).origin
    }

    /// A module's data. Reading a finished map's module depends on that module's cell and on no other.
    #[track_caller]
    pub fn module_data<'a>(&'a self, db: &'a dyn SourceDatabase, id: ModuleIdLt<'_>) -> &'a ModuleData {
        let id = unsafe { id.to_static() };
        self.try_module_data(db, id).unwrap_or_else(|| {
            // Said as an event first, so that the log has the steps that were running, which the
            // panic's message does not.
            let module_crate = salsa::with_attached_database(|db| id.krate(db))
                .map_or_else(|| "(no database attached)".to_owned(), crate_label);
            // Whether the id the lookup used is the id the module has now: a module made again has the id of its slot with
            // the next generation, and what holds the old one (a saved memo, an impl's location) asks for a module that
            // is not in the map though another with the same name and parents is.
            use salsa::plumbing::AsId as _;
            let wanted = format!("{id:?}");
            let same_fields_now: Vec<u64> = if self.frozen {
                crate_module_cells(db, self.krate())
                    .keys()
                    .filter(|key| format!("{key:?}") == wanted)
                    .map(|key| key.as_id().as_bits())
                    .collect()
            } else {
                Vec::new()
            };
            tracing::error!(
                target: "cordial::nameres",
                def_map_crate = %crate_label(self.krate()),
                module_crate = %module_crate,
                def_map_root = ?self.root,
                module = ?id,
                module_id = id.as_id().as_bits(),
                module_existence = ?salsa::Database::existence(db, id.as_id()),
                same_fields_now = ?same_fields_now,
                frozen = self.frozen,
                queries = %salsa::Backtrace::capture().map(|stack| stack.to_string()).unwrap_or_default(),
                "a module is not in the def map it was looked up in"
            );
            panic!("ModuleId not found in ModulesMap {:#?}: {id:#?}", self.root)
        })
    }

    /// The scope of a module, for a reader of `name` in it and of nothing else: the reader depends on the key of
    /// the name, found or not, and not on the module's scope as a whole. A map that is being made, and a block's
    /// map, are read whole.
    fn scope_read<'a>(&'a self, db: &'a dyn SourceDatabase, id: ModuleIdLt<'_>, name: &Name) -> &'a ItemScope {
        let id = unsafe { id.to_static() };
        tracing::trace!(
            target: "cordial::scope",
            module = ?id,
            name = name.as_str(),
            frozen = self.frozen,
            block = self.block.is_some(),
            "a name of a module is read"
        );
        if !self.frozen || self.block.is_some() {
            return &self.module_data(db, id).scope;
        }
        previous::note_read(self.krate, id);
        let Some(cell) = self.cell_of(db, id) else {
            return &self.module_data(db, id).scope;
        };
        let (data, durability) = salsa::keyed::unrecorded(db, || &**cell.data(db));
        let module = unsafe { id.to_db(db) };
        let key = ScopeKeyLt::new(db, module, name.clone());
        // The scope of a key is the crate of its module: making that crate's map for the first time says all its keys
        // changed, and no key of another crate.
        salsa::keyed::read_of(db, key_kinds::SCOPE_NAME, module.krate(db).as_id(), key.as_id(), durability);
        &data.scope
    }

    /// The traits in the scope of a module. The reader depends on the module's traits, as a key of its own, and not
    /// on the scope as a whole: a function added to the module does not make it run again.
    pub(crate) fn scope_traits<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
        id: ModuleIdLt<'_>,
    ) -> impl Iterator<Item = crate::TraitId> + 'a {
        self.scope_read(db, id, &traits_facet()).traits()
    }

    /// What `name` is in the scope of a module, in every namespace; legacy macros are not included. The reader
    /// depends on that name of that module.
    pub fn scope_get(&self, db: &dyn SourceDatabase, id: ModuleIdLt<'_>, name: &Name) -> PerNs {
        let found = self.scope_read(db, id, name).get(name);
        // The map of this crate is being made, and the name is one this module has by an import (a re-export): the module
        // that is being resolved for has what that module has, and not what the definition's module has, so it depends on
        // it. A name the module declares is the definition's module's own, and that is already followed.
        if !self.frozen
            && self.block.is_none()
            && (found.types.is_some_and(|item| item.import.is_some())
                || found.values.is_some_and(|item| item.import.is_some())
                || found.macros.is_some_and(|item| item.import.is_some()))
        {
            previous::note_local_read(self.krate, unsafe { id.to_static() });
        }
        found
    }

    /// The legacy macros `name` is in the textual scope of a module. The reader depends on that name of that
    /// module.
    pub(crate) fn scope_legacy_macro<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
        id: ModuleIdLt<'_>,
        name: &Name,
    ) -> Option<&'a [MacroId]> {
        self.scope_read(db, id, name).get_legacy_macro(name)
    }

    /// Whether the map has the module. A reader of it depends on that, and not on what the module holds.
    pub(crate) fn has_module(&self, db: &dyn SourceDatabase, id: ModuleIdLt<'_>) -> bool {
        let id = unsafe { id.to_static() };
        if !self.frozen && self.cells.is_empty() { self.modules.contains_key(&id) } else { self.cell_of(db, id).is_some() }
    }

    /// A module's data if the map has the module.
    #[track_caller]
    pub fn try_module_data<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
        id: ModuleIdLt<'_>,
    ) -> Option<&'a ModuleData> {
        let id = unsafe { id.to_static() };
        previous::note_read(self.krate, id);
        let caller = std::panic::Location::caller();
        if !self.frozen && self.cells.is_empty() {
            self.modules.get(&id)
        } else {
            self.cell_of(db, id).map(|cell| {
                Self::say_a_whole_module_is_read(db, id, caller);
                &**cell.data(db)
            })
        }
    }

    /// Say, when asked for by the `cordial::whole_module` target, that a module of a workspace crate's finished map is read
    /// as a whole (its parent, children and every name in it), with the call site and the queries that asked: what reads a
    /// module so is made again when any name in it changes.
    fn say_a_whole_module_is_read(db: &dyn SourceDatabase, id: ModuleId, caller: &std::panic::Location<'_>) {
        if !tracing::enabled!(target: "cordial::whole_module", tracing::Level::DEBUG) {
            return;
        }
        // The crates of the workspace: a library's are not changed by a flip, and there are thousands of their reads.
        if !matches!(id.krate(db).origin(db), base_db::CrateOrigin::Local { .. }) {
            return;
        }
        let Some(stack) = salsa::Backtrace::capture().map(|stack| stack.to_string()) else {
            return;
        };
        tracing::debug!(
            target: "cordial::whole_module",
            module = ?id,
            caller = %caller,
            queries = %stack.lines().take(4).collect::<Vec<_>>().join(" | "),
            "a module is read as a whole by the facts of a function"
        );
    }

    /// The cell of a module of a finished map. For a crate's map it is found by `crate_module_cell`, which says
    /// the same cell when other modules are added or dropped, so a reader of one module does not depend on them.
    fn cell_of(&self, db: &dyn SourceDatabase, id: ModuleId) -> Option<ModuleCell> {
        if let Some(cell) = self.cells.get(&id) {
            return Some(*cell);
        }
        tracing::trace!(target: "cordial::scope", module = ?id, frozen = self.frozen, "the cell of a module is asked for");
        if self.frozen { crate_module_cell(db, unsafe { id.to_db(db) }) } else { None }
    }

    /// Makes the finished map's modules cells, so that what reads one depends on that one, and says what each
    /// holds.
    /// Makes what the crate's attributes and preludes say a cell of the map, and leaves the map the edition only.
    fn keep_facts_in_a_cell(&mut self, db: &dyn SourceDatabase) {
        let edition = self.data.edition;
        let data = std::mem::replace(&mut self.data, Arc::new(DefMapCrateData::new(edition)));
        let DefMapCrateData {
            exported_derives,
            fn_proc_macro_mapping,
            fn_proc_macro_mapping_back,
            registered_tools,
            unstable_features,
            rustc_coherence_is_core,
            no_core,
            no_std,
            edition: _,
            recursion_limit,
        } = Arc::try_unwrap(data).unwrap_or_else(|shared| (*shared).clone());
        let cell = CrateFactsLt::new(
            db,
            unsafe { self.root.to_db(db) },
            self.prelude.take(),
            Arc::new(std::mem::take(&mut self.macro_use_prelude)),
            no_std,
            no_core,
            rustc_coherence_is_core,
            recursion_limit,
            Arc::new(unstable_features),
            Arc::new(registered_tools),
            Arc::new(exported_derives),
            Arc::new(fn_proc_macro_mapping),
            Arc::new(fn_proc_macro_mapping_back),
        );
        self.facts = Some(unsafe { cell.to_static() });
    }

    /// A crate's map hands its cells back, to be kept beside the map; a block's keeps them.
    pub(crate) fn freeze(
        &mut self,
        db: &dyn SourceDatabase,
    ) -> (FxHashMap<ModuleId, Arc<ModuleData>>, FxIndexMap<ModuleId, ModuleCell>, DefMapExtras) {
        let diagnostics = std::mem::take(&mut self.diagnostics);
        let cell = DiagnosticsCellLt::new(db, self.root, diagnostics);
        self.diagnostics_cell = Some(unsafe { cell.to_static() });
        let modules = std::mem::replace(&mut self.modules, ModulesMap::new());
        let mut held = FxHashMap::default();
        let mut cells = FxIndexMap::default();
        for (id, data) in modules.inner {
            let data = Arc::new(data);
            held.insert(id, Arc::clone(&data));
            let origin = data.origin;
            let cell = ModuleCellLt::new(db, id, origin, LazyModuleData::new(data));
            // The table the stale events join to: a cell's `data` and `origin` are the fields a changed key names.
            if self.block.is_none() && tracing::enabled!(target: "cordial::keyed", tracing::Level::DEBUG) {
                use salsa::plumbing::AsId;
                tracing::debug!(
                    target: "cordial::keyed",
                    cell = cell.as_id().as_bits(),
                    krate = %crate_label(self.krate()),
                    module = ?id,
                    origin = ?origin,
                    "a module's cell: what a changed `data` or `origin` key names"
                );
            }
            cells.insert(id, unsafe { cell.to_static() });
        }
        // Only a crate's map is frozen in this sense: a block's keeps its cells.
        self.frozen = self.block.is_none();
        if self.block.is_some() {
            self.cells = cells;
            (held, FxIndexMap::default(), DefMapExtras::default())
        } else {
            let extras = DefMapExtras {
                macro_def_to_macro_id: std::mem::take(&mut self.macro_def_to_macro_id),
                derive_helpers_in_scope: std::mem::take(&mut self.derive_helpers_in_scope),
            };
            self.keep_facts_in_a_cell(db);
            (held, cells, extras)
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash, serde::Serialize, serde::Deserialize)]
pub enum ModuleOrigin {
    CrateRoot {
        definition: EditionedFileId,
    },
    /// Note that non-inline modules, by definition, live inside non-macro file.
    File {
        is_mod_rs: bool,
        declaration: FileAstId<ast::Module>,
        declaration_tree_id: TreeId,
        definition: EditionedFileId,
    },
    Inline {
        definition_tree_id: TreeId,
        definition: FileAstId<ast::Module>,
    },
    /// Pseudo-module introduced by a block scope (contains only inner items).
    BlockExpr {
        id: BlockId,
        block: AstId<ast::BlockExpr>,
    },
}

impl ModuleOrigin {
    /// Same as `definition_source` but only returns the file id to prevent parsing the AST.
    pub fn definition_source_file_id(&self) -> HirFileId {
        match *self {
            ModuleOrigin::File { definition, .. } | ModuleOrigin::CrateRoot { definition } => definition.into(),
            ModuleOrigin::Inline { definition_tree_id, .. } => definition_tree_id.file_id(),
            ModuleOrigin::BlockExpr { block, .. } => block.file_id,
        }
    }

    pub fn definition_source_range(&self, db: &dyn SourceDatabase) -> InFile<TextRange> {
        match self {
            &ModuleOrigin::File { definition, .. } | &ModuleOrigin::CrateRoot { definition } => InFile::new(
                definition.into(),
                ErasedAstId::new(definition.into(), ROOT_ERASED_FILE_AST_ID).to_range(db),
            ),
            &ModuleOrigin::Inline { definition, definition_tree_id } => InFile::new(
                definition_tree_id.file_id(),
                AstId::new(definition_tree_id.file_id(), definition).to_range(db),
            ),
            ModuleOrigin::BlockExpr { block, .. } => InFile::new(block.file_id, block.to_range(db)),
        }
    }

    /// Returns a node which declares this module, either a `mod foo;` or a `mod foo {}`.
    /// `None` for the crate root or block.
    pub fn declaration_source(&self, db: &dyn SourceDatabase) -> Option<InFile<ast::Module>> {
        let decl = self.declaration()?;
        let value = decl.to_node(db);
        Some(InFile { file_id: decl.file_id, value })
    }

    /// Returns the range which declares this module, either a `mod foo;` or a `mod foo {}`.
    /// `None` for the crate root or block.
    pub fn declaration_source_range(&self, db: &dyn SourceDatabase) -> Option<InFile<TextRange>> {
        let decl = self.declaration()?;
        Some(InFile { file_id: decl.file_id, value: decl.to_range(db) })
    }

    pub fn declaration(&self) -> Option<AstId<ast::Module>> {
        match self {
            &ModuleOrigin::File { declaration, declaration_tree_id, .. } => {
                Some(AstId::new(declaration_tree_id.file_id(), declaration))
            }
            &ModuleOrigin::Inline { definition, definition_tree_id } => {
                Some(AstId::new(definition_tree_id.file_id(), definition))
            }
            ModuleOrigin::CrateRoot { .. } | ModuleOrigin::BlockExpr { .. } => None,
        }
    }

    pub fn file_id(&self) -> Option<EditionedFileId> {
        match self {
            ModuleOrigin::File { definition, .. } | ModuleOrigin::CrateRoot { definition } => {
                Some(*definition)
            }
            _ => None,
        }
    }

    pub fn is_inline(&self) -> bool {
        match self {
            ModuleOrigin::Inline { .. } | ModuleOrigin::BlockExpr { .. } => true,
            ModuleOrigin::CrateRoot { .. } | ModuleOrigin::File { .. } => false,
        }
    }

    /// Returns a node which defines this module.
    /// That is, a file or a `mod foo {}` with items.
    pub fn definition_source(&self, db: &dyn SourceDatabase) -> InFile<ModuleSource> {
        match self {
            &ModuleOrigin::File { definition: editioned_file_id, .. }
            | &ModuleOrigin::CrateRoot { definition: editioned_file_id } => {
                let sf = editioned_file_id.parse(db).tree();
                InFile::new(editioned_file_id.into(), ModuleSource::SourceFile(sf))
            }
            &ModuleOrigin::Inline { definition, definition_tree_id } => InFile::new(
                definition_tree_id.file_id(),
                ModuleSource::Module(
                    AstId::new(definition_tree_id.file_id(), definition).to_node(db),
                ),
            ),
            ModuleOrigin::BlockExpr { block, .. } => {
                InFile::new(block.file_id, ModuleSource::BlockExpr(block.to_node(db)))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModuleData {
    /// Where does this module come from?
    pub origin: ModuleOrigin,
    /// Declared visibility of this module.
    pub visibility: Visibility,
    /// Parent module in the same `DefMap`.
    ///
    /// [`None`] for block modules because they are always its `DefMap`'s root.
    pub parent: Option<ModuleId>,
    pub children: FxIndexMap<Name, ModuleId>,
    pub scope: ItemScope,
}

/// One module's data, as a tracked field: a reader of it depends on this module and not on the map.
///
/// The collector builds a map of plain [`ModuleData`]. When it has finished, the map is frozen into a cell per
/// module (`DefMap::freeze`). The cell is found again by the module's id when the query that made it runs
/// again, and its data keeps the revision it last changed in when equal, so a map in which only one module
/// differs is equal to the map before, and only what read that module's cell runs again.
#[salsa::tracked(debug, persist)]
pub struct ModuleCellLt<'db> {
    #[returns(copy)]
    pub module: ModuleIdLt<'db>,
    /// Where the module comes from: what finds the modules of a file reads this and not the module's data, so a name
    /// added to a module does not make it run again.
    #[tracked]
    #[returns(copy)]
    pub origin: ModuleOrigin,
    /// Shared with what remembers the map (see `previous`), so that remembering it does not copy it.
    #[tracked]
    #[returns(ref)]
    pub data: LazyModuleData,
}
pub type ModuleCell = ModuleCellLt<'static>;

mod lazy_data;
pub use lazy_data::{LazyModuleData, module_data_decoded};

impl<'db> ModuleCellLt<'db> {
    /// # Safety
    ///
    /// The cell is kept in the map of the query that made it, and read through the database that made it.
    unsafe fn to_static(self) -> ModuleCell {
        unsafe { std::mem::transmute(self) }
    }
}

/// The traits of a module and of its prelude that have an item called `name`, as a query of the module and the name: what looks a method up by name in the traits
/// in scope depends on this answer and not on the traits the module has, which a trait added to the module changes. A module the map in force does not have has none
/// (a saved state verifies what read it in a state that is another cfg's).
#[salsa::tracked(returns(ref), persist)]
fn module_traits_with_item_query<'db>(db: &'db dyn SourceDatabase, key: ScopeKeyLt<'db>) -> Box<[crate::TraitId]> {
    // SAFETY: the module is of this database, and is not kept.
    let module = unsafe { key.module(db).to_static() };
    let name = key.name(db);
    let def_map = module.def_map(db);
    if !def_map.has_module(db, module) {
        return Box::default();
    }
    let mut traits: rustc_hash::FxHashSet<crate::TraitId> = rustc_hash::FxHashSet::default();
    if let Some((prelude, _use)) = def_map.prelude(db) {
        traits.extend(prelude.def_map(db).scope_traits(db, prelude));
    }
    traits.extend(def_map.scope_traits(db, module));
    let mut found: Vec<crate::TraitId> = traits
        .into_iter()
        .filter(|&declared| declared.trait_items(db).items.iter().any(|(item, _)| item == name))
        .collect();
    found.sort_by_key(|declared| salsa::plumbing::AsId::as_id(declared).as_bits());
    found.into()
}

/// See [`module_traits_with_item_query`].
pub fn module_traits_with_item<'a>(db: &'a dyn SourceDatabase, module: ModuleId, name: &Name) -> &'a [crate::TraitId] {
    // SAFETY: the module is of this database, and is not kept.
    module_traits_with_item_query(db, ScopeKeyLt::new(db, unsafe { module.to_db(db) }, name.clone()))
}

/// A name in a module: what a reader of one name of a module's scope depends on, and not on the scope as a whole.
///
/// A reader says it read the key (`salsa::keyed::read`), found or not, and the map says which keys changed when it
/// is made again (`touch_changed_names`). A module that gains `mod tests` when `test` is on changes the key of
/// `tests` and no other, so what looked up `twice` in that module is not run again.
#[salsa::interned(debug, revisions = usize::MAX, persist)]
pub struct ScopeKeyLt {
    #[returns(copy)]
    pub module: ModuleIdLt<'db>,
    #[returns(ref)]
    pub name: Name,
}

/// Take what the cells of a state that has just been restored hold of each crate's modules, so that the first map made of a
/// crate says what changed against them and not that everything has. Called once, after the state is restored and before
/// anything is written. A revision is begun after the cells are read, because a tracked struct has to be made again in a
/// revision before it is read in it, and what makes them again may be asked for in the revision this is called in.
pub fn seed_previous_maps_from_cells(db: &mut dyn SourceDatabase) {
    previous::seed_from_cells(db);
    salsa::Database::synthetic_write(db, salsa::Durability::LOW);
}

/// The name of the key of a module's traits. It is not a name that can be written, so that no lookup is of it.
fn traits_facet() -> Name {
    Name::new_symbol_root(Symbol::intern("#traits"))
}

/// The name of the key of the cell of a module, which changes when the module is added to a map or dropped from it. It is not a name that can be written.
fn cell_facet() -> Name {
    Name::new_symbol_root(Symbol::intern("#cell"))
}

/// The name of the key of a module's impls (inherent, trait and derived) and its unnamed consts, which the impls of a crate are
/// collected from. It is not a name that can be written, so that no lookup is of it.
fn impls_facet() -> Name {
    Name::new_symbol_root(Symbol::intern("#impls"))
}

/// The kinds of keys the definition maps are read by, and what says what each holds now (see `salsa::keyed::read_of`), so that what read one can be kept by what it held.
pub mod key_kinds {
    use std::hash::{Hash as _, Hasher as _};

    use super::*;

    /// A name, or a facet, of a module's scope: a [`ScopeKeyLt`].
    pub const SCOPE_NAME: u32 = 1;
    /// The modules of a crate that a file holds: a [`FileInCrateLt`].
    pub const MODULES_IN_FILE: u32 = 2;
    /// The crates that have a file as a module: a `FileKey`.
    pub const FILE_OWNERS: u32 = 3;

    /// Say what the keys of the definition maps hold.
    #[tracing::instrument(level = "debug", skip(db))]
    pub fn describe(db: &mut dyn salsa::Database) {
        <dyn salsa::Database>::describe_keys::<dyn SourceDatabase>(db, SCOPE_NAME, scope_name_holds);
        <dyn salsa::Database>::describe_keys::<dyn SourceDatabase>(db, MODULES_IN_FILE, modules_in_file_holds);
        <dyn salsa::Database>::describe_keys::<dyn SourceDatabase>(db, FILE_OWNERS, file_owners_hold);
    }

    fn number(write: impl FnOnce(&mut rustc_hash::FxHasher)) -> u64 {
        let mut hasher = rustc_hash::FxHasher::default();
        write(&mut hasher);
        hasher.finish()
    }

    /// What the owner of the names compares to say whether the key changed, of the module as it is now: ids are never reused in a state, so their numbers say which.
    ///
    /// A describer is called while a query is being computed, to compare what a kept result of it read: it reads what owns the keys, and no query that reads them.
    fn scope_name_holds(db: &dyn SourceDatabase, _scope: salsa::Id, key: salsa::Id) -> Option<u64> {
        let key = ScopeKeyLt::from_id(key);
        let holds = salsa::keyed::unrecorded(db, || {
            // SAFETY: The module is of this database, and is not kept.
            let module = unsafe { key.module(db).to_static() };
            let name = key.name(db);
            // From the table of the crate's cells, which owns the keys, and not by the module's cell or its map: those read these keys, and the one comparing may be
            // one of them, which asking for would be a cycle.
            let cell = crate_modules_cell(db, module.krate(db)).cells(db).get(&module).copied();
            number(|hasher| {
                let Some(cell) = cell else {
                    false.hash(hasher);
                    return;
                };
                true.hash(hasher);
                if *name == cell_facet() {
                    // Which cell, with its generation, and not whether there is one: a result that is the cell is not the answer once the module has another.
                    cell.as_id().as_bits().hash(hasher);
                    return;
                }
                let scope = &cell.data(db).scope;
                if *name == traits_facet() {
                    let mut traits: Vec<String> = scope.traits().map(|found| format!("{found:?}")).collect();
                    traits.sort();
                    traits.hash(hasher);
                } else if *name == impls_facet() {
                    let mut impls: Vec<String> = scope
                        .inherent_impls()
                        .chain(scope.trait_impls())
                        .map(|found| format!("{found:?}"))
                        .chain(scope.builtin_derive_impls().map(|found| format!("{found:?}")))
                        .chain(scope.unnamed_consts().map(|found| format!("{found:?}")))
                        .collect();
                    impls.sort();
                    impls.hash(hasher);
                } else {
                    scope.found(name).hash(hasher);
                }
            })
        })
        .0;
        Some(holds)
    }

    fn modules_in_file_holds(db: &dyn SourceDatabase, _scope: salsa::Id, key: salsa::Id) -> Option<u64> {
        let key = FileInCrateLt::from_id(key);
        let holds = salsa::keyed::unrecorded(db, || {
            let (krate, file) = (key.krate(db), key.file(db));
            let mut found: Vec<u64> = crate_modules_cell(db, krate)
                .cells(db)
                .iter()
                .filter(|(_, cell)| cell.origin(db).file_id().map(|file_id| file_id.file_id(db)) == Some(file))
                .map(|(id, _)| id.as_id().as_bits())
                .collect();
            found.sort_unstable();
            number(|hasher| found.hash(hasher))
        })
        .0;
        Some(holds)
    }

    fn file_owners_hold(db: &dyn SourceDatabase, scope: salsa::Id, key: salsa::Id) -> Option<u64> {
        let (owners_key, key) = (crate::OwnersKey::from_id(scope), base_db::FileKey::from_id(key));
        let holds = salsa::keyed::unrecorded(db, || {
            let file = *key.file(db);
            let table = crate::module_file_owners_cell(db, owners_key).table(db);
            let start = table.partition_point(|(owned, _)| *owned < file.index());
            let owners: Vec<u64> = table[start..].iter().take_while(|(owned, _)| *owned == file.index()).map(|(_, krate)| krate.as_id().as_bits()).collect();
            number(|hasher| owners.hash(hasher))
        })
        .0;
        Some(holds)
    }
}

/// Say, for the `cordial::keyed` target, what a key that is touched stands for: the table a stale event's `changed_key`
/// is joined to, since a bare id of a key names nothing to a person reading the log.
fn say_the_key_is_touched(krate: Crate, bits: u64, module: Option<ModuleId>, what: &str) {
    if tracing::enabled!(target: "cordial::keyed", tracing::Level::DEBUG) {
        tracing::debug!(
            target: "cordial::keyed",
            key = bits,
            krate = %crate_label(krate),
            module = ?module,
            what,
            "a key is touched: what a changed `keyed` key names"
        );
    }
}

/// What a lookup of `name` finds in `scope`, if there is one.
fn found_in<'a>(scope: Option<&'a ItemScope>, name: &Name) -> Option<(PerNs, Option<&'a [MacroId]>)> {
    scope.map(|scope| scope.found(name))
}

/// Says which keys of the modules of a map changed from the map made before it: every key of a module that was
/// added or dropped, and every one a changed module finds something else by. With no map before, nothing says what
/// changed, and every key has.
fn touch_changed_names(
    db: &dyn SourceDatabase,
    krate: Crate,
    before: Option<&FxHashMap<ModuleId, Arc<ModuleData>>>,
    now: &FxHashMap<ModuleId, Arc<ModuleData>>,
) {
    let Some(before) = before else {
        say_the_key_is_touched(krate, krate.as_id().as_bits(), None, "every key of the crate: no map before it to say what changed");
        salsa::keyed::touch_all(db, krate.as_id());
        // A crate with no map before has every file it has a module in as one it did not have.
        let files: rustc_hash::FxHashSet<FileId> = now.values().filter_map(|data| data.origin.file_id().map(|file_id| file_id.file_id(db))).collect();
        for file in files {
            salsa::keyed::touch(db, base_db::FileKey::new(db, file).as_id());
        }
        for &module in now.keys() {
            salsa::keyed::touch(db, ScopeKeyLt::new(db, unsafe { module.to_db(db) }, cell_facet()).as_id());
        }
        return;
    };
    let mut touched = 0u64;
    let mut touch = |module: ModuleId, old: Option<&ItemScope>, new: Option<&ItemScope>| {
        let names: rustc_hash::FxHashSet<&Name> =
            old.into_iter().chain(new).flat_map(ItemScope::lookup_names).collect();
        for name in names {
            if found_in(old, name) != found_in(new, name) {
                let key = ScopeKeyLt::new(db, unsafe { module.to_db(db) }, name.clone());
                say_the_key_is_touched(krate, key.as_id().as_bits(), Some(module), name.as_str());
                salsa::keyed::touch(db, key.as_id());
                touched += 1;
            }
        }
        if old.is_none() != new.is_none() {
            let key = ScopeKeyLt::new(db, unsafe { module.to_db(db) }, cell_facet());
            say_the_key_is_touched(krate, key.as_id().as_bits(), Some(module), "#cell");
            salsa::keyed::touch(db, key.as_id());
            touched += 1;
        }
        let traits = |scope: Option<&ItemScope>| scope.map(|scope| scope.traits().collect::<rustc_hash::FxHashSet<_>>());
        if traits(old).unwrap_or_default() != traits(new).unwrap_or_default() {
            let key = ScopeKeyLt::new(db, unsafe { module.to_db(db) }, traits_facet());
            say_the_key_is_touched(krate, key.as_id().as_bits(), Some(module), "#traits");
            salsa::keyed::touch(db, key.as_id());
            touched += 1;
        }
        let impls = |scope: Option<&ItemScope>| {
            scope.map(|scope| {
                (
                    scope.inherent_impls().collect::<rustc_hash::FxHashSet<_>>(),
                    scope.trait_impls().collect::<rustc_hash::FxHashSet<_>>(),
                    scope.builtin_derive_impls().collect::<rustc_hash::FxHashSet<_>>(),
                    scope.unnamed_consts().collect::<rustc_hash::FxHashSet<_>>(),
                )
            })
        };
        if impls(old).unwrap_or_default() != impls(new).unwrap_or_default() {
            let key = ScopeKeyLt::new(db, unsafe { module.to_db(db) }, impls_facet());
            say_the_key_is_touched(krate, key.as_id().as_bits(), Some(module), "#impls");
            salsa::keyed::touch(db, key.as_id());
            touched += 1;
        }
    };
    for (&module, new) in now {
        match before.get(&module) {
            Some(old) if Arc::ptr_eq(old, new) || old == new => {}
            old => touch(module, old.map(|data| &data.scope), Some(&new.scope)),
        }
    }
    for (&module, old) in before {
        if !now.contains_key(&module) {
            touch(module, Some(&old.scope), None);
        }
    }
    // The modules of a file are a key of their own: the files of the modules that came, went or moved.
    let file_of = |data: &ModuleData| data.origin.file_id().map(|file_id| file_id.file_id(db));
    let mut files_touched = 0u64;
    let mut touch_file = |file: Option<FileId>| {
        if let Some(file) = file {
            let key = FileInCrateLt::new(db, krate, file);
            say_the_key_is_touched(krate, key.as_id().as_bits(), None, &format!("the modules of file {file:?}"));
            salsa::keyed::touch(db, key.as_id());
            // The crates that have a module in the file are what the owners of the file are made of.
            salsa::keyed::touch(db, base_db::FileKey::new(db, file).as_id());
            files_touched += 1;
        }
    };
    for (&module, new) in now {
        match before.get(&module) {
            Some(old) if file_of(old) == file_of(new) => {}
            old => {
                touch_file(old.and_then(|data| file_of(data)));
                touch_file(file_of(new));
            }
        }
    }
    for (&module, old) in before {
        if !now.contains_key(&module) {
            touch_file(file_of(old));
        }
    }
    tracing::debug!(
        target: "cordial::nameres",
        keys_that_changed = touched,
        files_whose_modules_changed = files_touched,
        modules_before = before.len() as u64,
        modules_now = now.len() as u64,
        "the names of a map that are not what they were"
    );
}

/// What a crate's attributes and its preludes say, a field each, as tracked fields: a reader of the limit on
/// recursion does not depend on the features the crate enables, and a flip that turns `feature(test)` on runs none
/// of what reads the preludes or the limit. One cell a crate, found again by its root module when the map is made
/// again; its fields keep the revision they last changed in when equal.
#[salsa::tracked(debug, persist)]
pub struct CrateFactsLt<'db> {
    #[returns(copy)]
    pub root: ModuleIdLt<'db>,
    #[tracked]
    #[returns(copy)]
    pub prelude: Option<(ModuleId, Option<UseId>)>,
    #[tracked]
    #[returns(ref)]
    pub macro_use_prelude: Arc<FxHashMap<Name, (MacroId, Option<ExternCrateId>)>>,
    #[tracked]
    #[returns(copy)]
    pub no_std: bool,
    #[tracked]
    #[returns(copy)]
    pub no_core: bool,
    #[tracked]
    #[returns(copy)]
    pub rustc_coherence_is_core: bool,
    #[tracked]
    #[returns(copy)]
    pub recursion_limit: Option<u32>,
    #[tracked]
    #[returns(ref)]
    pub unstable_features: Arc<UnstableFeatures>,
    #[tracked]
    #[returns(ref)]
    pub registered_tools: Arc<Vec<Symbol>>,
    #[tracked]
    #[returns(ref)]
    pub exported_derives: Arc<FxHashMap<MacroId, Box<[Name]>>>,
    #[tracked]
    #[returns(ref)]
    pub fn_proc_macro_mapping: Arc<FxHashMap<FunctionId, ProcMacroId>>,
    #[tracked]
    #[returns(ref)]
    pub fn_proc_macro_mapping_back: Arc<FxHashMap<ProcMacroId, FunctionId>>,
}
pub type CrateFacts = CrateFactsLt<'static>;

impl<'db> CrateFactsLt<'db> {
    /// # Safety
    ///
    /// The cell is kept in the map of the query that made it, and read through the database that made it.
    unsafe fn to_static(self) -> CrateFacts {
        unsafe { std::mem::transmute(self) }
    }
}

/// A finished map's diagnostics. They hold the crate's options, so they differ under any flip of the cfg: a
/// reader of a module does not depend on them, and a reader of them (the diagnostics of a module) does.
#[salsa::tracked(debug, persist)]
pub struct DiagnosticsCellLt<'db> {
    /// The root module of the map these are the diagnostics of: a crate's map and each block's have their own,
    /// where the crate is every one's, and a database restored from a state finds a struct again by its identity.
    #[returns(copy)]
    pub root: ModuleIdLt<'db>,
    #[tracked]
    #[returns(ref)]
    pub diagnostics: Vec<DefDiagnostic>,
}
pub type DiagnosticsCell = DiagnosticsCellLt<'static>;

impl<'db> DiagnosticsCellLt<'db> {
    /// # Safety
    ///
    /// The cell is kept in the map of the query that made it, and read through the database that made it.
    unsafe fn to_static(self) -> DiagnosticsCell {
        unsafe { std::mem::transmute(self) }
    }
}

#[inline]
pub fn crate_def_map(db: &dyn SourceDatabase, crate_id: Crate) -> &DefMap {
    external_def_map(db, crate_id)
}

/// Local declaration and cached member keys, for retiring completed semantic values.
///
/// Read the persisted owner directly so restoring a context does not recreate the
/// external-map projection just to enumerate these keys. The owner may decode or
/// recompute on this read. Member/variant lists are read only when their existing memos
/// are verified and final in this revision, including encoded saved results.
/// Follow existing tracked-output links to already-current block maps and repeat
/// declaration selection there. Absent or stale member/block queries are not
/// executed just to retire their values. Missing producer records add no keys.
/// Local declarative expanders are selected from interned macro locations,
/// without compiling them; builtins, procedural and imported macros are excluded.
/// Item trees use explicit file/block-and-crate keys from the same local owners.
pub fn crate_declared_query_keys(
    db: &mut dyn SourceDatabase,
    crate_id: Crate,
) -> Vec<salsa::Id> {
    let mut keys = def_map_declared_query_keys(db, Either::Left(crate_id));
    let mut pending = keys.clone();
    pending.push(crate_id.as_id());
    let mut visited_blocks = rustc_hash::FxHashSet::default();
    loop {
        let outputs = db.tracked_output_keys(&pending);
        let blocks = db.cached_query_keys(&outputs, &["block_def_map"]);
        pending.clear();
        for key in blocks {
            if visited_blocks.insert(key) {
                // This query's exact input is a BlockId; the memo selector has
                // checked its ingredient and current/final value before this read.
                let block = BlockId::from_id(key);
                pending.extend(def_map_declared_query_keys(db, Either::Right(block)));
            }
        }
        if pending.is_empty() {
            break;
        }
        keys.extend(pending.iter().copied());
    }
    keys
}

fn def_map_declared_query_keys(
    db: &mut dyn SourceDatabase,
    owner: Either<Crate, BlockId>,
) -> Vec<salsa::Id> {
    let map: &DefMap = match owner {
        Either::Left(krate) => &crate_local_def_map(db, krate).def_map,
        Either::Right(block) => block_def_map(db, block),
    };
    let mut keys: Vec<_> = map.declared_query_keys(db).collect();
    keys.extend(map.item_tree_query_keys(db));
    let krate = map.krate;
    keys.extend(map.macro_definitions(db).values().filter_map(|&mac| {
        mac.declarative_expander_key(db).map(|key| key.as_id())
    }));
    let owners: Vec<_> = map.modules(db).flat_map(|(_, module)| {
        module.scope.declarations()
            .filter_map(|def| match def {
                crate::ModuleDefId::TraitId(id) => Some(Either::Left(id)),
                _ => None,
            })
            .chain(module.scope.impls().map(Either::Right))
    }).collect();
    let enums: Vec<_> = map.modules(db)
        .flat_map(|(_, module)| module.scope.declarations())
        .filter_map(|def| match def {
            crate::ModuleDefId::AdtId(crate::AdtId::EnumId(id)) => Some(id),
            _ => None,
        })
        .collect();
    let mut owner_keys: Vec<_> = owners.iter()
        .map(|owner| match owner {
            Either::Left(id) => id.as_id(),
            Either::Right(id) => id.as_id(),
        })
        .collect();
    owner_keys.extend(enums.iter().map(|id| id.as_id()));
    if owner_keys.is_empty() {
        return keys;
    }
    let cached: rustc_hash::FxHashSet<_> = db
        .cached_query_keys(
            &owner_keys,
            &["TraitItems::query_with_diagnostics_", "ImplItems::of_", "EnumVariants::of_"],
        )
        .into_iter()
        .collect();
    tracing::debug!(
        target: "cordial::eviction",
        owners = owners.len() as u64,
        enums = enums.len() as u64,
        members_cached = cached.len() as u64,
        "the traits, impls and enums of a crate, and how many of them have their members cached"
    );
    for owner in owners {
        let (items, calls) = match owner {
            Either::Left(id) if cached.contains(&id.as_id()) => {
                let items = id.trait_items(db);
                (&items.items, &items.macro_calls)
            }
            Either::Right(id) if cached.contains(&id.as_id()) => {
                let items = id.impl_items(db);
                (&items.items, &items.macro_calls)
            }
            _ => continue,
        };
        keys.extend(items.iter().map(|(_, id)| id.as_id()));
        keys.extend(calls.iter().map(|(_, id)| id.as_id()));
        keys.extend(calls.iter().map(|(_, id)| {
            FileItemTreeKey::new(db, HirFileId::from(*id), krate).as_id()
        }));
    }
    for id in enums {
        if cached.contains(&id.as_id()) {
            keys.extend(id.enum_variants(db).variants.values().map(|(id, _)| id.as_id()));
        }
    }
    keys
}

// Keep the large payloads in the query memo so spilling that memo can release them.
// Tracked module/block identities are still created by the same owner query.
#[derive(Debug, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DefMapPair {
    pub(crate) def_map: Arc<DefMap>,
    pub(crate) local: Arc<LocalDefMap>,
    /// The cells of the map's modules: not in the map, which is the same when a module is added or dropped.
    pub(crate) cells: Arc<FxIndexMap<ModuleId, ModuleCell>>,
    /// What the map says that no name resolution reads, so that a map that says something more of it (a macro
    /// defined, a derive with helpers, in a module the cfg adds) is the map it was.
    pub(crate) extras: Arc<DefMapExtras>,
}

/// How a map differs from the one it was, as counts and a first example of each: what only the old one has, what only the
/// new one has, and what both have and differs.
fn difference_of_maps<'new, K: std::fmt::Debug, V: PartialEq + std::fmt::Debug>(
    old: Vec<(&K, &V)>,
    new_lookup: &dyn Fn(&K) -> Option<&'new V>,
    new_len: usize,
) -> String {
    let (mut only_old, mut changed, mut shared) = (0_usize, 0_usize, 0_usize);
    let (mut first_only_old, mut first_changed) = (None, None);
    for (key, value) in &old {
        match new_lookup(key) {
            None => {
                only_old += 1;
                first_only_old.get_or_insert_with(|| format!("{key:?}"));
            }
            Some(other) if other != *value => {
                changed += 1;
                shared += 1;
                first_changed.get_or_insert_with(|| format!("{key:?}: {value:?} -> {other:?}"));
            }
            Some(_) => shared += 1,
        }
    }
    let only_new = new_len.saturating_sub(shared);
    format!(
        "(old {}, new {new_len}; only in the old {only_old}, only in the new {only_new}, changed {changed}; first only in the old: {first_only_old:?}; first changed: {first_changed:?})",
        old.len()
    )
}

impl DefMap {
    /// The fields of this map that are not what `other`'s are, by name: a map is the map it was when there are none.
    fn differing_fields(&self, other: &Self) -> Vec<&'static str> {
        let Self {
            krate,
            block,
            root,
            modules,
            cells,
            frozen,
            facts,
            prelude,
            macro_use_prelude,
            derive_helpers_in_scope,
            macro_def_to_macro_id,
            diagnostics,
            diagnostics_cell,
            data,
        } = self;
        let mut differing = Vec::new();
        macro_rules! compare {
            ($($field:ident),*) => { $(if $field != &other.$field { differing.push(stringify!($field)); })* };
        }
        compare!(
            krate, block, root, modules, cells, frozen, facts, prelude, macro_use_prelude, derive_helpers_in_scope,
            macro_def_to_macro_id, diagnostics, diagnostics_cell, data
        );
        differing
    }
}

impl PartialEq for DefMap {
    fn eq(&self, other: &Self) -> bool {
        self.differing_fields(other).is_empty()
    }
}

impl PartialEq for DefMapPair {
    fn eq(&self, other: &Self) -> bool {
        // Which part of a crate's map is not what it was, said where it is found: a map that is not the one it was makes
        // everything that read it run again, and nothing else says why.
        let mut differing: Vec<String> = Vec::new();
        if self.def_map != other.def_map {
            differing.push(format!("def_map {:?}", self.def_map.differing_fields(&other.def_map)));
        }
        if self.local != other.local {
            differing.push("local".to_owned());
        }
        if self.cells != other.cells {
            differing.push(format!(
                "cells {}",
                difference_of_maps(self.cells.iter().collect(), &|key| other.cells.get(key), other.cells.len())
            ));
        }
        if self.extras != other.extras {
            let (old, new) = (&self.extras, &other.extras);
            differing.push(format!(
                "extras: macro_def_to_macro_id {}; derive_helpers_in_scope {}",
                difference_of_maps(
                    old.macro_def_to_macro_id.iter().collect(),
                    &|key| new.macro_def_to_macro_id.get(key),
                    new.macro_def_to_macro_id.len()
                ),
                difference_of_maps(
                    old.derive_helpers_in_scope.iter().collect(),
                    &|key| new.derive_helpers_in_scope.get(key),
                    new.derive_helpers_in_scope.len()
                ),
            ));
        }
        if !differing.is_empty() {
            tracing::debug!(
                target: "cordial::nameres",
                krate = ?self.def_map.krate,
                differing = ?differing,
                "a crate's map is not the map it was"
            );
        }
        differing.is_empty()
    }
}

/// The helper attributes that derives from other crates, and the built-in ones, put in scope of each item.
pub(crate) type DeriveHelpers = FxHashMap<AstId<ast::Item>, Vec<(Name, MacroId, Either<MacroCallId, BuiltinDeriveImplId>)>>;

/// [`DeriveHelpers`] as a state saves them, in an order of their own.
pub(crate) type DeriveHelpersSaved = Vec<(AstId<ast::Item>, Vec<(Name, MacroId, Either<MacroCallId, BuiltinDeriveImplId>)>)>;

/// What a crate's map says of macro definitions and derive helpers, read by whoever asks for them and by no
/// resolution of a name.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DefMapExtras {
    pub(crate) macro_def_to_macro_id: FxHashMap<ErasedAstId, MacroId>,
    pub(crate) derive_helpers_in_scope: DeriveHelpers,
}

// Independent projections backdate external and local changes separately. They share
// allocations with the persisted owner, and must also be evicted to release the maps. They are persisted, as the
// projections of the cells and the extras are: a query that is not persisted is replaced, in the memos of what read it,
// by the persisted inputs it read, so a restored run would find what read the map out of date whenever the owner's
// cells or extras are what changed (a cfg that is flipped adds modules and takes them away), though the map is the one it
// was. What was saved of what read the map is verified in the state the next run starts in, which can be another one than it
// was recorded in: the queries that name an item (an impl's or a trait's items, a block's map, an attribute macro call)
// answer "absent" for one that state does not have, and do not panic.
#[salsa::tracked(returns(ref), persist)]
fn external_def_map(db: &dyn SourceDatabase, crate_id: Crate) -> Arc<DefMap> {
    Arc::clone(&crate_local_def_map(db, crate_id).def_map)
}


/// The cells of the modules of a crate's finished map, and what a map says that no resolution of a name reads: made from
/// the owner and persisted, as the owner is, so that a restored run is told them and does not ask for them, and so
/// that what reads them runs again when they change and not when the owner is made again with the same ones.
#[salsa::tracked(returns(ref), persist)]
fn crate_module_cells(db: &dyn SourceDatabase, crate_id: Crate) -> Arc<FxIndexMap<ModuleId, ModuleCell>> {
    let cells = Arc::clone(&crate_local_def_map(db, crate_id).cells);
    // Which module has which cell, by name: what read the whole map is matched by its handles, and a cell made again for the same module is another handle.
    if tracing::enabled!(target: "cordial::scope", tracing::Level::DEBUG) {
        use salsa::plumbing::AsId as _;
        let said: Vec<String> = salsa::keyed::unrecorded(db, || {
            cells
                .iter()
                .map(|(module, cell)| format!("{}:{:#x}={:#x}", module.name_or_empty(db).as_str(), module.as_id().as_bits(), cell.as_id().as_bits()))
                .collect()
        })
        .0;
        tracing::debug!(target: "cordial::scope", krate = %crate_label(crate_id), cells = %said.join(" "), "the cells of a crate's modules, by module");
    }
    cells
}

/// What a crate's map was made from, as a query of its own and saved: a process that takes up the state reads it before anything is written, for the map it makes after an edit to
/// take from the one before what the edit did not change. It is made when a state is about to be saved (`prime_crate_records`) and not by every map a flip makes: it hashes the tree
/// of every file the map was made from, and a flipped map is not saved.
#[salsa::tracked(returns(ref), persist)]
pub(crate) fn crate_record(db: &dyn SourceDatabase, crate_id: Crate) -> Arc<previous::Record> {
    // The map the record is of: what is read here is made again when the map is.
    let _ = crate_local_def_map(db, crate_id);
    Arc::new(previous::record_of_last_map(db, crate_id))
}

/// Have the layers that flips are recorded in put back the fields of the cells of the maps as they put back memos: what a flip writes in a cell is the flip's, and the cell is left
/// with the values, and the dates, it had before. A query that made a struct of a kind not said here is run again at every swap, and the map makes three kinds: all of them are
/// said, with those the queries that read the map make.
#[tracing::instrument(level = "debug", skip(db))]
pub fn keep_cells_over_layers(db: &mut dyn salsa::Database) {
    type Facts = (
        ModuleIdLt<'static>,
        Option<(ModuleId, Option<UseId>)>,
        Arc<FxHashMap<Name, (MacroId, Option<ExternCrateId>)>>,
        bool,
        bool,
        bool,
        Option<u32>,
        Arc<UnstableFeatures>,
        Arc<Vec<Symbol>>,
        Arc<FxHashMap<MacroId, Box<[Name]>>>,
        Arc<FxHashMap<FunctionId, ProcMacroId>>,
        Arc<FxHashMap<ProcMacroId, FunctionId>>,
    );
    let kept = [
        ("module", <dyn salsa::Database>::keep_fields_over_layers::<ModuleCellLt<'static>, (ModuleIdLt<'static>, ModuleOrigin, LazyModuleData)>(db)),
        ("crate facts", <dyn salsa::Database>::keep_fields_over_layers::<CrateFactsLt<'static>, Facts>(db)),
        ("diagnostics", <dyn salsa::Database>::keep_fields_over_layers::<DiagnosticsCellLt<'static>, (ModuleIdLt<'static>, Vec<DefDiagnostic>)>(db)),
        ("crate modules", <dyn salsa::Database>::keep_fields_over_layers::<CrateModulesLt<'static>, (Crate, Arc<FxIndexMap<ModuleId, ModuleCell>>)>(db)),
        ("file owners", <dyn salsa::Database>::keep_fields_over_layers::<crate::ModuleFileOwnersLt<'static>, (u32, Box<[(u32, Crate)]>)>(db)),
    ];
    for (cell, _) in kept.iter().filter(|(_, kept)| !kept) {
        tracing::error!(target: "cordial::def_map", cell, "the fields of a cell are not the ones said: a flip writes them back by running the query that made them");
    }
}

/// Make the record of the map of each crate of the workspace, so that the state that is saved holds it.
pub fn prime_crate_records(db: &dyn SourceDatabase, crates: &[Crate]) {
    for &krate in crates {
        if krate.origin(db).is_local() {
            let name = krate.display_name(db).as_ref().map_or_else(|| "(unnamed)".to_owned(), ToString::to_string);
            tracing::info!(target: "cordial::cache", krate = %name, "the record of a crate's map is about to be made");
            let started = std::time::Instant::now();
            let _ = crate_record(db, krate);
            tracing::info!(target: "cordial::cache", krate = %name, micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX), "the record of a crate's map is made");
        }
    }
}

#[salsa::tracked(returns(ref), persist)]
fn crate_extras(db: &dyn SourceDatabase, crate_id: Crate) -> Arc<DefMapExtras> {
    Arc::clone(&crate_local_def_map(db, crate_id).extras)
}

/// The cells of a crate's modules, as a tracked field of a cell of its own: what reads the set a field at a time (the
/// modules of one file) says it did not depend on the field and depends on a key, and what asks for the cell depends on
/// the cell being the crate's, which it is whatever the set is.
#[salsa::tracked(debug, persist)]
pub struct CrateModulesLt<'db> {
    #[returns(copy)]
    pub krate: Crate,
    #[tracked]
    #[returns(ref)]
    pub cells: Arc<FxIndexMap<ModuleId, ModuleCell>>,
}

#[salsa::tracked(returns(copy), persist)]
fn crate_modules_cell(db: &dyn SourceDatabase, krate: Crate) -> CrateModulesLt<'_> {
    let cells = Arc::clone(&crate_local_def_map(db, krate).cells);
    tracing::trace!(
        target: "cordial::scope",
        krate = ?krate,
        modules = cells.len() as u64,
        "the cell of a crate's modules is made again"
    );
    CrateModulesLt::new(db, krate, cells)
}

/// A file of a crate: what the modules of a file are asked of.
#[salsa::interned(debug, revisions = usize::MAX, persist)]
pub struct FileInCrateLt {
    #[returns(copy)]
    pub krate: Crate,
    #[returns(copy)]
    pub file: FileId,
}

/// The files that the modules of the finished map of `krate` come from, with the files they include as modules by `include!` left to the caller:
/// read from each module's origin and nothing else of it.
pub fn module_files_of(db: &dyn SourceDatabase, krate: Crate) -> Vec<FileId> {
    crate_module_cells(db, krate).values().filter_map(|cell| cell.origin(db).file_id().map(|file| file.file_id(db))).collect()
}

/// The modules of the finished map of `krate` that are in `file`, read from the query of the file and the crate and not from the map: what asks
/// depends on this list, which a flip of the cfg or an edit of another file leaves as it was, and not on the map as a whole, which they do not.
pub fn modules_in_file_of(db: &dyn SourceDatabase, krate: Crate, file: FileId) -> Vec<ModuleId> {
    crate_modules_in_file(db, FileInCrateLt::new(db, krate, file)).clone()
}

/// The modules of a crate's finished map that are in a file, by where each comes from. The same list when modules
/// are added or dropped in other files, so what asks for the modules of one file does not run again for them.
#[salsa::tracked(returns(ref), persist)]
fn crate_modules_in_file<'db>(db: &'db dyn SourceDatabase, key: FileInCrateLt<'db>) -> Vec<ModuleId> {
    let (krate, file) = (key.krate(db), key.file(db));
    // The cell holds the set of modules in a field the reader does not depend on: it depends on the cell being the
    // crate's, and on the key of its file, and not on the set of modules of the crate as a whole.
    let modules = crate_modules_cell(db, krate);
    let (mut found, durability): (Vec<ModuleId>, _) = salsa::keyed::unrecorded(db, || {
        modules
            .cells(db)
            .iter()
            .filter(|(_, cell)| cell.origin(db).file_id().map(|file_id| file_id.file_id(db)) == Some(file))
            .map(|(&id, _)| id)
            .collect()
    });
    salsa::keyed::read_of(db, key_kinds::MODULES_IN_FILE, krate.as_id(), key.as_id(), durability);
    found.sort_by_key(|id| id.as_id().as_bits());
    tracing::trace!(
        target: "cordial::scope",
        krate = ?krate,
        file = ?file,
        modules = found.len() as u64,
        "the modules of a file are found: read as the key of the file, not as the set of the crate's modules"
    );
    found
}

/// The cell of one module of a crate's finished map. It is the cell it was when modules are added or dropped, so
/// what reads it does not run again for them, and it is not there when the module is not in the map.
///
/// It reads the persisted owner directly, as the readers of the whole set do, and is persisted itself, so that a
/// restored run is told the cell and does not ask for it.
#[salsa::tracked(returns(copy), persist)]
fn crate_module_cell<'db>(db: &'db dyn SourceDatabase, module: ModuleIdLt<'db>) -> Option<ModuleCell> {
    // Read through the cell of the crate's modules, a field of it unrecorded, and by the key of the module: the cell of a module is what it was
    // when other modules are added or dropped, and what asked for it was asked again for each of them.
    let krate = module.krate(db);
    let modules = crate_modules_cell(db, krate);
    let (cell, durability) = salsa::keyed::unrecorded(db, || modules.cells(db).get(&unsafe { module.to_static() }).copied());
    let key = ScopeKeyLt::new(db, module, cell_facet());
    salsa::keyed::read_of(db, key_kinds::SCOPE_NAME, krate.as_id(), key.as_id(), durability);
    cell
}

#[salsa::tracked(returns(ref), persist)]
pub(crate) fn local_def_map(db: &dyn SourceDatabase, crate_id: Crate) -> Arc<LocalDefMap> {
    // What a reader holds of a crate's extern prelude is the crate, which is what it is in every revision: what it asks of the prelude it asks of
    // [`extern_prelude_lookup`], and the prelude itself is the pair's.
    let _ = db;
    Arc::new(LocalDefMap { extern_prelude: FxIndexMap::default(), krate: Some(crate_id) })
}

#[salsa::tracked(returns(ref), persist)]
pub(crate) fn crate_local_def_map(db: &dyn SourceDatabase, crate_id: Crate) -> DefMapPair {
    let krate = crate_id.data(db);
    let _p = tracing::info_span!(
        "crate_def_map_query",
        name=?crate_id
            .display_name(db)
            .as_ref()
            .map(|it| it.crate_name().to_smolstr())
            .unwrap_or_default()
    )
    .entered();

    let root_file_id = crate_id.root_file_id(db);
    let module_data = ModuleData::new(
        ModuleOrigin::CrateRoot { definition: root_file_id },
        Visibility::Public,
        None,
    );

    let def_map = DefMap::empty(
        db,
        crate_id,
        Arc::new(DefMapCrateData::new(krate.edition)),
        module_data,
        None,
    );
    let collecting = previous::Collecting::begin(crate_id);
    let (def_map, local_def_map, reads) =
        collector::collect_defs(db, def_map, TreeId::new(root_file_id.into(), None), None);
    let read = collecting.end();

    let mut def_map = def_map;
    // What the map said of each module, kept before the cells take it.
    let mut said: FxHashMap<ModuleId, Vec<diagnostics::DefDiagnostic>> = FxHashMap::default();
    for diagnostic in &def_map.diagnostics {
        said.entry(diagnostic.in_module).or_default().push(diagnostic.clone());
    }
    let (held, cells, extras) = def_map.freeze(db);
    // The map before it: the one this process made, or, in a process that was restored, the one the cells it was restored
    // with were made from.
    let recalled = previous::recall(db, crate_id);
    let seeded = if recalled.is_none() { previous::take_seed(db, crate_id) } else { None };
    touch_changed_names(db, crate_id, recalled.as_deref().map(|built| &built.modules).or(seeded.as_ref()), &held);
    let def_map = Arc::new(def_map);
    previous::remember(db, crate_id, &def_map, held, reads, said, read, extras.derive_helpers_in_scope.clone());
    DefMapPair { def_map, local: Arc::new(local_def_map), cells: Arc::new(cells), extras: Arc::new(extras) }
}

#[salsa::tracked(returns(ref), persist)]
pub fn block_def_map<'db>(db: &'db dyn SourceDatabase, block_id: BlockIdLt<'db>) -> DefMap {
    let _p = tracing::info_span!("block_def_map_query").entered();
    let block_id = unsafe { block_id.to_static() };
    let ast_id = block_id.ast_id(db);
    let module = unsafe { block_id.module(db).to_static() };

    let visibility = Visibility::Module(module, VisibilityExplicitness::Implicit);
    let module_data =
        ModuleData::new(ModuleOrigin::BlockExpr { block: ast_id, id: block_id }, visibility, None);

    let krate = module.krate(db);
    tracing::trace!(
        target: "cordial::nameres",
        parent_crate = ?krate,
        parent_module = ?module,
        "computing the def map of a block"
    );
    // A block's map shares the crate's cell of facts and reads from it what it needs, a field at a time: it does not
    // depend on the crate's attributes it does not read.
    let crate_map = crate_def_map(db, krate);
    let local_def_map = local_def_map(db, krate);
    let mut def_map = DefMap::empty(
        db,
        krate,
        Arc::new(DefMapCrateData::new(crate_map.data.edition)),
        module_data,
        Some(BlockInfo { block: block_id, parent: module }),
    );
    def_map.facts = crate_map.facts;

    // A saved state holds the blocks of bodies in modules that only another cfg declares, and verifying what read one asks
    // for its map in the state where the module is not: a block of nothing has nothing in it.
    let (parent_map, _) = module.local_def_map(db);
    let mut def_map = if parent_map.has_module(db, module) {
        collector::collect_defs(db, def_map, TreeId::new(ast_id.file_id, Some(block_id)), Some(local_def_map)).0
    } else {
        tracing::debug!(
            target: "cordial::nameres",
            parent_module = ?module,
            "the module of a block is not in the map in force, so the block has nothing in it"
        );
        def_map
    };
    let _ = def_map.freeze(db);
    def_map
}

impl DefMap {
    pub fn edition(&self) -> Edition {
        self.data.edition
    }

    fn empty(
        db: &dyn SourceDatabase,
        krate: Crate,
        crate_data: Arc<DefMapCrateData>,
        module_data: ModuleData,
        block: Option<BlockInfo>,
    ) -> DefMap {
        let mut modules = ModulesMap::new();
        let root = unsafe {
            ModuleIdLt::new(
                db,
                krate,
                block.map(|it| it.block),
                None,
                Name::new_symbol_root(sym::__empty),
            )
            .to_static()
        };
        modules.insert(root, module_data);

        DefMap {
            block,
            root,
            modules,
            cells: FxIndexMap::default(),
            frozen: false,
            facts: None,
            krate,
            prelude: None,
            macro_use_prelude: FxHashMap::default(),
            derive_helpers_in_scope: FxHashMap::default(),
            diagnostics: Vec::new(),
            diagnostics_cell: None,
            data: crate_data,
            macro_def_to_macro_id: FxHashMap::default(),
        }
    }
    fn shrink_to_fit(&mut self) {
        // Exhaustive match to require handling new fields.
        let Self {
            macro_use_prelude,
            diagnostics,
            diagnostics_cell: _,
            modules,
            cells,
            frozen: _,
            facts: _,
            derive_helpers_in_scope,
            root: _,
            block: _,
            krate: _,
            prelude: _,
            data: _,
            macro_def_to_macro_id,
        } = self;

        macro_def_to_macro_id.shrink_to_fit();
        macro_use_prelude.shrink_to_fit();
        diagnostics.shrink_to_fit();
        modules.shrink_to_fit();
        cells.shrink_to_fit();
        derive_helpers_in_scope.shrink_to_fit();
        for (_, module) in modules.iter_mut() {
            module.children.shrink_to_fit();
            module.scope.shrink_to_fit();
        }
    }
}

impl DefMap {
    /// Returns all modules in the crate that are associated with the given file. Reads where each module comes from
    /// and nothing else of it.
    pub fn modules_for_file<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
        file_id: FileId,
    ) -> impl Iterator<Item = ModuleId> + 'a {
        let building = self.modules.iter().map(|(id, data)| (id, data.origin));
        let block_cells = self.cells.iter().map(move |(&id, cell)| (id, cell.origin(db)));
        let in_this_file = move |(id, origin): (ModuleId, ModuleOrigin)| {
            (origin.file_id().map(|file_id| file_id.file_id(db)) == Some(file_id)).then_some(id)
        };
        let crate_ids = self
            .frozen
            .then(|| crate_modules_in_file(db, FileInCrateLt::new(db, self.krate, file_id)))
            .into_iter()
            .flat_map(|ids| ids.iter().copied());
        building.chain(block_cells).filter_map(in_this_file).chain(crate_ids)
    }

    #[track_caller]
    pub fn modules<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
    ) -> impl Iterator<Item = (ModuleId, &'a ModuleData)> + 'a {
        Self::say_the_modules_are_read(db, self.krate, std::panic::Location::caller());
        let cells = self.cells.iter().map(move |(&id, cell)| (id, &**cell.data(db)));
        let crate_cells = self
            .frozen
            .then(|| crate_module_cells(db, self.krate))
            .into_iter()
            .flat_map(|cells| cells.iter())
            .map(move |(&id, cell)| (id, &**cell.data(db)));
        self.modules.iter().chain(cells).chain(crate_cells)
    }

    /// The modules of this map, and nothing that any holds: what asks depends on which modules there are, and on no module's
    /// contents (`modules` reads each of them whole, which is every name in every module).
    pub fn module_ids<'a>(&'a self, db: &'a dyn SourceDatabase) -> impl Iterator<Item = ModuleId> + 'a {
        let crate_cells = self
            .frozen
            .then(|| crate_module_cells(db, self.krate))
            .into_iter()
            .flat_map(|cells| cells.keys().copied());
        self.modules.keys().copied().chain(self.cells.keys().copied()).chain(crate_cells)
    }

    /// The scope of a module, for a reader of its impls and unnamed consts and of nothing else (`inherent_impls`,
    /// `trait_impls`, `builtin_derive_impls`, `unnamed_consts`): the reader depends on the key of the module's impls, which a
    /// name added to the module does not change. A map that is being made, and a block's map, are read whole.
    pub fn scope_impls<'a>(&'a self, db: &'a dyn SourceDatabase, id: ModuleIdLt<'_>) -> &'a ItemScope {
        self.scope_read(db, id, &impls_facet())
    }

    /// Query keys declared in this map's modules, excluding imports and inherited names.
    ///
    /// Used to retire module-level semantic values without scanning interned locations.
    /// The iterator reads existing facts only; keys may repeat. Associated items, enum
    /// variants and declarations in body-local block maps are not enumerated here.
    /// Macro definitions come from the local definition table, not the inherited
    /// legacy namespace stored in every module scope.
    fn declared_query_keys<'a>(&'a self, db: &'a dyn SourceDatabase) -> impl Iterator<Item = salsa::Id> + 'a {
        // A module the copy was given is the original's, and a scope that declares it names it: it is not ours.
        let foreign: rustc_hash::FxHashSet<salsa::Id> = self
            .modules(db)
            .flat_map(|(_, module)| module.children.values())
            .filter(|child| child.krate(db) != self.krate)
            .map(|child| child.as_id())
            .collect();
        self.modules(db).flat_map(|(id, module)| {
            std::iter::once(id.as_id()).chain(module.scope.declared_query_keys())
        }).chain(self.macro_definitions(db).values().map(|id| id.as_id()))
            .filter(move |key| !foreign.contains(key))
    }

    /// Enumerate local tree locations already recorded by collection. Empty macro
    /// expansions still have call records; imported namespaces are not tree owners.
    fn item_tree_query_keys(&self, db: &dyn SourceDatabase) -> Vec<salsa::Id> {
        let mut keys = Vec::new();
        for (_, module) in self.modules(db) {
            match module.origin {
                ModuleOrigin::CrateRoot { definition } => {
                    keys.push(FileItemTreeKey::new(db, HirFileId::from(definition), self.krate).as_id());
                }
                ModuleOrigin::File { definition, declaration_tree_id, .. } => {
                    keys.push(FileItemTreeKey::new(db, HirFileId::from(definition), self.krate).as_id());
                    keys.push(declaration_tree_id.query_key(db, self.krate));
                }
                ModuleOrigin::Inline { definition_tree_id, .. } => {
                    keys.push(definition_tree_id.query_key(db, self.krate));
                }
                ModuleOrigin::BlockExpr { id, block } => {
                    keys.push(TreeId::new(block.file_id, Some(id)).query_key(db, self.krate));
                }
            }
            keys.extend(module.scope.all_macro_calls().map(|id| {
                FileItemTreeKey::new(db, HirFileId::from(id), self.krate).as_id()
            }));
        }
        keys
    }

    /// Returns all inline modules (mod name { ... }) in the crate that are associated with the given macro expansion.
    pub fn inline_modules_for_macro_file<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
        file_id: MacroCallId,
    ) -> impl Iterator<Item = ModuleId> + 'a {
        self.modules(db)
            .filter(move |(_, data)| {
                matches!(
                    data.origin,
                    ModuleOrigin::Inline { definition_tree_id, .. }
                    if definition_tree_id.file_id().macro_file() == Some(file_id)
                )
            })
            .map(|(id, _)| id)
    }

    pub fn derive_helpers_in_scope<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
        id: AstId<ast::Adt>,
    ) -> Option<&'a [(Name, MacroId, Either<MacroCallId, BuiltinDeriveImplId>)]> {
        self.derive_helpers(db).get(&id.map(|it| it.upcast())).map(Deref::deref)
    }

    /// The derive helpers in scope of each item: a finished crate's map says them beside itself.
    pub(crate) fn derive_helpers<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
    ) -> &'a FxHashMap<AstId<ast::Item>, Vec<(Name, MacroId, Either<MacroCallId, BuiltinDeriveImplId>)>> {
        if self.frozen && self.block.is_none() {
            &crate_extras(db, self.krate).derive_helpers_in_scope
        } else {
            &self.derive_helpers_in_scope
        }
    }

    /// The macro each macro definition made: a finished crate's map says it beside itself.
    pub fn macro_definitions<'a>(&'a self, db: &'a dyn SourceDatabase) -> &'a FxHashMap<ErasedAstId, MacroId> {
        if self.frozen && self.block.is_none() {
            &crate_extras(db, self.krate).macro_def_to_macro_id
        } else {
            &self.macro_def_to_macro_id
        }
    }

    pub fn registered_tools<'a>(&'a self, db: &'a dyn SourceDatabase) -> &'a [Symbol] {
        match self.facts {
            Some(facts) => facts.registered_tools(db),
            None => &self.data.registered_tools,
        }
    }

    #[inline]
    pub fn features<'a>(&'a self, db: &'a dyn SourceDatabase) -> &'a UnstableFeatures {
        match self.facts {
            Some(facts) => facts.unstable_features(db),
            None => &self.data.unstable_features,
        }
    }

    pub fn is_rustc_coherence_is_core(&self, db: &dyn SourceDatabase) -> bool {
        match self.facts {
            Some(facts) => facts.rustc_coherence_is_core(db),
            None => self.data.rustc_coherence_is_core,
        }
    }

    pub fn is_no_std(&self, db: &dyn SourceDatabase) -> bool {
        match self.facts {
            Some(facts) => facts.no_std(db) || facts.no_core(db),
            None => self.data.no_std || self.data.no_core,
        }
    }

    pub fn is_no_core(&self, db: &dyn SourceDatabase) -> bool {
        match self.facts {
            Some(facts) => facts.no_core(db),
            None => self.data.no_core,
        }
    }

    pub fn fn_as_proc_macro(&self, db: &dyn SourceDatabase, id: FunctionId) -> Option<ProcMacroId> {
        match self.facts {
            Some(facts) => facts.fn_proc_macro_mapping(db).get(&id).copied(),
            None => self.data.fn_proc_macro_mapping.get(&id).copied(),
        }
    }

    pub fn proc_macro_as_fn(&self, db: &dyn SourceDatabase, id: ProcMacroId) -> Option<FunctionId> {
        match self.facts {
            Some(facts) => facts.fn_proc_macro_mapping_back(db).get(&id).copied(),
            None => self.data.fn_proc_macro_mapping_back.get(&id).copied(),
        }
    }

    /// The names a derive of `macro_id` makes helper attributes of.
    pub(crate) fn exported_derive<'a>(&'a self, db: &'a dyn SourceDatabase, macro_id: MacroId) -> Option<&'a [Name]> {
        match self.facts {
            Some(facts) => facts.exported_derives(db).get(&macro_id).map(|names| &**names),
            None => self.data.exported_derives.get(&macro_id).map(|names| &**names),
        }
    }

    /// What the crate's attributes say, as a plain value: the map of a block is made with it, and a hash says it.
    pub(crate) fn crate_data(&self, db: &dyn SourceDatabase) -> Arc<DefMapCrateData> {
        match self.facts {
            None => Arc::clone(&self.data),
            Some(facts) => Arc::new(DefMapCrateData {
                exported_derives: (**facts.exported_derives(db)).clone(),
                fn_proc_macro_mapping: (**facts.fn_proc_macro_mapping(db)).clone(),
                fn_proc_macro_mapping_back: (**facts.fn_proc_macro_mapping_back(db)).clone(),
                registered_tools: (**facts.registered_tools(db)).clone(),
                unstable_features: (**facts.unstable_features(db)).clone(),
                rustc_coherence_is_core: facts.rustc_coherence_is_core(db),
                no_core: facts.no_core(db),
                no_std: facts.no_std(db),
                edition: self.data.edition,
                recursion_limit: facts.recursion_limit(db),
            }),
        }
    }

    pub fn krate(&self) -> Crate {
        self.krate
    }

    #[inline]
    pub fn crate_root(&self, db: &dyn SourceDatabase) -> ModuleId {
        match self.block {
            Some(_) => crate_def_map(db, self.krate()).root,
            None => self.root,
        }
    }

    /// This is the same as [`Self::crate_root`] for crate def maps, but for block def maps, it
    /// returns the root block module.
    pub fn root_module_id(&self) -> ModuleId {
        self.root
    }

    /// If this `DefMap` is for a block expression, returns the module containing the block (which
    /// might again be a block, or a module inside a block).
    pub fn parent(&self) -> Option<ModuleId> {
        Some(self.block?.parent)
    }

    /// Returns the module containing `local_mod`, either the parent `mod`, or the module (or block) containing
    /// the block, if `self` corresponds to a block expression.
    pub fn containing_module(
        &self,
        db: &dyn SourceDatabase,
        local_mod: ModuleIdLt<'_>,
    ) -> Option<ModuleId> {
        match *unsafe { local_mod.to_static() }.containing_module_inside_def_map(db) {
            Some(parent) => Some(unsafe { parent.to_static() }),
            None => self.block.map(|BlockInfo { parent, .. }| parent),
        }
    }

    /// Get a reference to the def map's diagnostics.
    pub fn diagnostics<'a>(&'a self, db: &'a dyn SourceDatabase) -> &'a [DefDiagnostic] {
        match self.diagnostics_cell {
            Some(cell) => cell.diagnostics(db).as_slice(),
            None => self.diagnostics.as_slice(),
        }
    }

    pub fn recursion_limit(&self, db: &dyn SourceDatabase) -> u32 {
        // 128 is the default in rustc
        match self.facts {
            Some(facts) => facts.recursion_limit(db),
            None => self.data.recursion_limit,
        }
        .unwrap_or(128)
    }

    // FIXME: this can use some more human-readable format (ideally, an IR
    // even), as this should be a great debugging aid.
    pub fn dump(&self, db: &dyn SourceDatabase) -> String {
        let mut buf = String::new();
        let mut current_map = self;
        while let Some(block) = current_map.block {
            go(&mut buf, db, current_map, "(block scope)", current_map.root);
            buf.push('\n');
            current_map = block.parent.def_map(db);
        }
        go(&mut buf, db, current_map, "crate", current_map.root);
        return buf;

        fn go(
            buf: &mut String,
            db: &dyn SourceDatabase,
            map: &DefMap,
            path: &str,
            module: ModuleId,
        ) {
            format_to!(buf, "{}\n", path);

            map.module_data(db, module).scope.dump(db, buf);

            for (name, child) in map.module_data(db, module).children.iter().sorted_by(|a, b| Ord::cmp(&a.0, &b.0))
            {
                let path = format!("{path}::{}", name.display(db, Edition::LATEST));
                buf.push('\n');
                go(buf, db, map, &path, *child);
            }
        }
    }
}

impl DefMap {
    pub(crate) fn block_id(&self) -> Option<BlockId> {
        self.block.map(|block| block.block)
    }

    pub(crate) fn prelude(&self, db: &dyn SourceDatabase) -> Option<(ModuleId, Option<UseId>)> {
        match self.facts {
            Some(facts) if self.frozen => facts.prelude(db),
            _ => self.prelude,
        }
    }

    pub(crate) fn macro_use_prelude<'a>(
        &'a self,
        db: &'a dyn SourceDatabase,
    ) -> &'a FxHashMap<Name, (MacroId, Option<ExternCrateId>)> {
        match self.facts {
            Some(facts) if self.frozen => facts.macro_use_prelude(db),
            _ => &self.macro_use_prelude,
        }
    }

    pub(crate) fn resolve_path(
        &self,
        local_def_map: &LocalDefMap,
        db: &dyn SourceDatabase,
        original_module: ModuleId,
        path: &ModPath,
        shadow: BuiltinShadowMode,
        expected_macro_subns: Option<MacroSubNs>,
    ) -> (PerNs, Option<usize>) {
        let res = self.resolve_path_fp_with_macro(
            local_def_map,
            db,
            ResolveMode::Other,
            original_module,
            path,
            shadow,
            expected_macro_subns,
        );
        (res.resolved_def, res.segment_index)
    }

    /// The first `Option<usize>` points at the `Enum` segment in case of `Enum::Variant`, the second
    /// points at the unresolved segments.
    pub(crate) fn resolve_path_locally(
        &self,
        local_def_map: &LocalDefMap,
        db: &dyn SourceDatabase,
        original_module: ModuleId,
        path: &ModPath,
        shadow: BuiltinShadowMode,
    ) -> (PerNs, Option<usize>, ResolvePathResultPrefixInfo) {
        let res = self.resolve_path_fp_with_macro_single(
            local_def_map,
            db,
            ResolveMode::Other,
            original_module,
            path,
            shadow,
            None, // Currently this function isn't used for macro resolution.
        );
        (res.resolved_def, res.segment_index, res.prefix_info)
    }

    /// Ascends the `DefMap` hierarchy and calls `f` with every `DefMap` and containing module.
    ///
    /// If `f` returns `Some(val)`, iteration is stopped and `Some(val)` is returned. If `f` returns
    /// `None`, iteration continues.
    pub(crate) fn with_ancestor_maps<'db, T>(
        &self,
        db: &'db dyn SourceDatabase,
        local_mod: ModuleIdLt<'db>,
        f: &mut dyn FnMut(&DefMap, ModuleIdLt<'db>) -> Option<T>,
    ) -> Option<T> {
        if let Some(it) = f(self, local_mod) {
            return Some(it);
        }
        let mut block = self.block;
        while let Some(block_info) = block {
            let parent = block_info.parent.def_map(db);
            if let Some(it) = f(parent, block_info.parent) {
                return Some(it);
            }
            block = parent.block;
        }

        None
    }
}

impl ModuleData {
    pub(crate) fn new(
        origin: ModuleOrigin,
        visibility: Visibility,
        parent: Option<ModuleId>,
    ) -> Self {
        ModuleData {
            origin,
            visibility,
            parent,
            children: Default::default(),
            scope: ItemScope::default(),
        }
    }

    /// Returns a node which defines this module. That is, a file or a `mod foo {}` with items.
    pub fn definition_source(&self, db: &dyn SourceDatabase) -> InFile<ModuleSource> {
        self.origin.definition_source(db)
    }

    /// Same as [`ModuleData::definition_source`] but only returns the file id to prevent parsing the ASt.
    pub fn definition_source_file_id(&self) -> HirFileId {
        self.origin.definition_source_file_id()
    }

    pub fn definition_source_range(&self, db: &dyn SourceDatabase) -> InFile<TextRange> {
        self.origin.definition_source_range(db)
    }

    /// Returns a node which declares this module, either a `mod foo;` or a `mod foo {}`.
    /// `None` for the crate root or block.
    pub fn declaration_source(&self, db: &dyn SourceDatabase) -> Option<InFile<ast::Module>> {
        self.origin.declaration_source(db)
    }

    /// Returns the range which declares this module, either a `mod foo;` or a `mod foo {}`.
    /// `None` for the crate root or block.
    pub fn declaration_source_range(&self, db: &dyn SourceDatabase) -> Option<InFile<TextRange>> {
        self.origin.declaration_source_range(db)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleSource {
    SourceFile(ast::SourceFile),
    Module(ast::Module),
    BlockExpr(ast::BlockExpr),
}

impl ModuleSource {
    pub fn node(&self) -> SyntaxNode {
        match self {
            ModuleSource::SourceFile(it) => it.syntax().clone(),
            ModuleSource::Module(it) => it.syntax().clone(),
            ModuleSource::BlockExpr(it) => it.syntax().clone(),
        }
    }
}

/// See `sub_namespace_match()`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MacroSubNs {
    /// Function-like macros, suffixed with `!`.
    Bang,
    /// Macros inside attributes, i.e. attribute macros and derive macros.
    Attr,
}

pub(crate) fn macro_styles_from_id(db: &dyn SourceDatabase, macro_id: MacroId) -> MacroCallStyles {
    let expander = match macro_id {
        MacroId::Macro2Id(it) => it.lookup(db).expander,
        MacroId::MacroRulesId(it) => it.lookup(db).expander,
        MacroId::ProcMacroId(it) => {
            return match it.lookup(db).kind {
                ProcMacroKind::CustomDerive => MacroCallStyles::DERIVE,
                ProcMacroKind::Bang => MacroCallStyles::FN_LIKE,
                ProcMacroKind::Attr => MacroCallStyles::ATTR,
            };
        }
    };

    match expander {
        MacroExpander::Declarative { styles } => styles,
        // Eager macros aren't *guaranteed* to be bang macros, but they *are* all bang macros currently.
        MacroExpander::BuiltIn(_) | MacroExpander::BuiltInEager(_) => MacroCallStyles::FN_LIKE,
        MacroExpander::BuiltInAttr(_) => MacroCallStyles::ATTR,
        MacroExpander::BuiltInDerive(_) => MacroCallStyles::DERIVE,
        MacroExpander::UnimplementedBuiltIn => MacroCallStyles::all(), // Unknown.
    }
}

/// Quoted from [rustc]:
/// Macro namespace is separated into two sub-namespaces, one for bang macros and
/// one for attribute-like macros (attributes, derives).
/// We ignore resolutions from one sub-namespace when searching names in scope for another.
///
/// [rustc]: https://github.com/rust-lang/rust/blob/1.69.0/compiler/rustc_resolve/src/macros.rs#L75
fn sub_namespace_match(
    db: &dyn SourceDatabase,
    macro_id: MacroId,
    expected: Option<MacroSubNs>,
) -> bool {
    let candidate = macro_styles_from_id(db, macro_id);
    match expected {
        Some(MacroSubNs::Bang) => candidate.contains(MacroCallStyles::FN_LIKE),
        Some(MacroSubNs::Attr) => {
            candidate.contains(MacroCallStyles::ATTR) || candidate.contains(MacroCallStyles::DERIVE)
        }
        // If we aren't expecting a specific sub-namespace
        // (e.g. in `use` declarations), match any macro.
        None => true,
    }
}

/// A newtype wrapper around `FxHashMap<ModuleId, ModuleData>` that implements `IndexMut`.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModulesMap {
    inner: FxIndexMap<ModuleId, ModuleData>,
}

impl ModulesMap {
    fn new() -> Self {
        Self { inner: FxIndexMap::default() }
    }

    fn iter(&self) -> impl Iterator<Item = (ModuleId, &ModuleData)> + '_ {
        self.inner.iter().map(|(&k, v)| (k, v))
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = (ModuleId, &mut ModuleData)> + '_ {
        self.inner.iter_mut().map(|(&k, v)| (k, v))
    }
}

impl Deref for ModulesMap {
    type Target = FxIndexMap<ModuleId, ModuleData>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for ModulesMap {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl Index<ModuleIdLt<'_>> for ModulesMap {
    type Output = ModuleData;

    fn index(&self, id: ModuleIdLt<'_>) -> &ModuleData {
        self.inner
            .get(&unsafe { id.to_static() })
            .unwrap_or_else(|| panic!("ModuleId not found in ModulesMap: {id:#?}"))
    }
}

impl IndexMut<ModuleId> for ModulesMap {
    fn index_mut(&mut self, id: ModuleId) -> &mut ModuleData {
        self.inner
            .get_mut(&id)
            .unwrap_or_else(|| panic!("ModuleId not found in ModulesMap: {id:#?}"))
    }
}
