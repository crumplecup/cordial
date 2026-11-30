//! The crates a cfg context flips, and what the loader keeps of the copies an earlier version made.
//!
//! A context is read by writing its cfg into the workspace's own crates and putting the ordinary cfg back (see
//! `contexts::flip`): nothing is copied. What is left here of copies is the way to name a file a copy was made from, which
//! the identity of an item that an old saved state holds needs.

use std::collections::{BTreeSet, HashMap};

use ra_ap_hir::{AssocItem, Crate, Function, ModuleDef, attach_db};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::Crate as InputCrate;
use ra_ap_vfs::FileId;
use tracing::instrument;

use super::SourceDatabase;
use crate::SemanticContextKey;

/// The ordinary crates a context flips: the context's cfg is written into each while the context is read, and the ordinary cfg
/// is written back. Nothing is copied: what the context names is the ordinary build's own files and crates.
#[derive(Debug, Clone, derive_getters::Getters)]
pub struct ContextCrates {
    context: SemanticContextKey,
    #[getter(skip)]
    crates: BTreeSet<InputCrate>,
}

impl ContextCrates {
    /// A context whose cfg is flipped in the `crates` themselves.
    #[instrument(level = "trace", skip(crates))]
    pub(super) fn in_place(context: SemanticContextKey, crates: impl IntoIterator<Item = InputCrate>) -> Self {
        Self { context, crates: crates.into_iter().collect() }
    }

    /// How many crates this context flips: each is a definition map to build under its cfg.
    #[instrument(level = "trace", skip(self))]
    pub fn crate_count(&self) -> usize {
        self.crates.len()
    }

    /// The crates this context flips, as a set.
    #[instrument(level = "trace", skip(self))]
    pub(super) fn crate_set(&self) -> BTreeSet<InputCrate> {
        self.crates.clone()
    }

    /// The file this context reads for `original`: the original itself, for the crates are flipped in place.
    pub(super) fn file_for(&self, original: FileId) -> Option<FileId> {
        Some(original)
    }

    /// The original of each copy: there are none.
    pub(super) fn originals(&self) -> HashMap<FileId, FileId> {
        HashMap::new()
    }
}

impl SourceDatabase {
    /// The workspace's own crates as the ordinary build has them: the local
    /// crates, without the copies contexts added.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn ordinary_crates(&self) -> BTreeSet<InputCrate> {
        attach_db(&self.db, || {
            Crate::all(&self.db)
                .into_iter()
                .filter(|krate| krate.origin(&self.db).is_local())
                .map(|krate| krate.base())
                .collect()
        })
    }

    /// The crates cfg contexts are about: the ordinary build's local crates that belong to a
    /// workspace member. A path dependency is local to rust-analyzer (it has no registry source)
    /// but nothing of it is analysed, so a gate in its files asks for no context and a context
    /// does not copy it: each copy is a definition map to build under the context's cfg, and the
    /// copies of a project's dependencies are the larger share of a context's cost.
    ///
    /// A crate belongs to the package whose directory is the deepest one holding its root file.
    /// With no workspace, or a crate in no package, every local crate counts.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn analysed_crates(&self) -> BTreeSet<InputCrate> {
        let local = self.ordinary_crates();
        let Some(workspace) = self.workspace.as_ref() else {
            return local;
        };
        let packages: Vec<(&std::path::Path, bool)> = workspace
            .packages()
            .iter()
            .map(|package| (package.root().as_path(), true))
            .chain(
                self.external_packages
                    .iter()
                    .map(|package| (package.root().as_path(), false)),
            )
            .collect();
        attach_db(&self.db, || {
            local
                .into_iter()
                .filter(|base| {
                    let krate = Crate::from(*base);
                    let Some(root) =
                        super::item_key::vfs_path_of(&self.db, krate.root_file(&self.db))
                    else {
                        return true;
                    };
                    let Some(root) = root.as_path() else {
                        return true;
                    };
                    let root: &std::path::Path = root.as_ref();
                    packages
                        .iter()
                        .filter(|(directory, _)| root.starts_with(directory))
                        .max_by_key(|(directory, _)| directory.components().count())
                        .is_none_or(|(_, member)| *member)
                })
                .collect()
        })
    }

    /// The crates a pass over `paths` can be affected by, of those cfg contexts are about: the crates that hold the
    /// files, and every crate they depend on, since a cfg flipped in a dependency changes what the files see. A
    /// crate that holds none of the files and is not depended on by one that does cannot change a fact about them,
    /// so a context that is flipped, settled and planned over these alone costs what the target reaches and not what
    /// the workspace holds. With no file in any crate, every crate cfg contexts are about counts.
    #[instrument(level = "debug", skip(self, paths))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn crates_reaching(&self, paths: &[std::path::PathBuf]) -> BTreeSet<InputCrate> {
        let analysed = self.analysed_crates();
        let mut pending: Vec<Crate> = paths
            .iter()
            .filter_map(|path| self.file_id(path).ok())
            .flat_map(|file| {
                ra_ap_ide_db::base_db::relevant_crates(&self.db, file)
                    .iter()
                    .map(|krate| Crate::from(*krate))
                    .collect::<Vec<_>>()
            })
            .collect();
        let reached = attach_db(&self.db, || {
            let mut reached = BTreeSet::new();
            while let Some(krate) = pending.pop() {
                if !reached.insert(krate.base()) {
                    continue;
                }
                pending.extend(krate.dependencies(&self.db).into_iter().map(|dependency| dependency.krate));
            }
            reached
        });
        let reached: BTreeSet<InputCrate> = reached.intersection(&analysed).copied().collect();
        tracing::info!(
            target: "cordial::semantic::contexts",
            files = paths.len() as u64,
            reached = reached.len() as u64,
            analysed = analysed.len() as u64,
            "the crates a pass over the target's files can be affected by, of those cfg contexts are about"
        );
        if reached.is_empty() { analysed } else { reached }
    }

}

/// Every function a crate declares: free functions, trait methods and the
/// methods of each impl.
#[instrument(level = "debug", skip(db))]
#[hotpath::measure]
pub(in crate::loader::database) fn functions_of(db: &RootDatabase, krate: Crate) -> Vec<Function> {
    let mut functions = Vec::new();
    for module in krate.modules(db) {
        for declaration in module.declarations(db) {
            match declaration {
                ModuleDef::Function(function) => functions.push(function),
                ModuleDef::Trait(declared) => functions.extend(
                    declared
                        .items(db)
                        .into_iter()
                        .filter_map(|item| match item {
                            AssocItem::Function(function) => Some(function),
                            _ => None,
                        }),
                ),
                _ => {}
            }
        }
        for implementation in module.impl_defs(db) {
            functions.extend(
                implementation
                    .items(db)
                    .into_iter()
                    .filter_map(|item| match item {
                        AssocItem::Function(function) => Some(function),
                        _ => None,
                    }),
            );
        }
    }
    functions
}

/// Every declaration a crate makes that facts can name: its functions, types,
/// traits and constants, including the associated items of impls and traits.
#[instrument(level = "debug", skip(db))]
#[hotpath::measure]
pub(super) fn declared_in(db: &RootDatabase, krate: Crate) -> Vec<ModuleDef> {
    declared_in_modules(db, krate.modules(db))
}

/// The modules of `krate` that `file` is the module of, and the modules written inside them, which are the file's too: a derive in `mod inner { ... }`, or in a
/// module that a macro called in the file made, is generated from the file. A module with a file of its own is another file's.
#[instrument(level = "debug", skip(db))]
#[hotpath::measure]
pub(super) fn modules_written_in(db: &RootDatabase, krate: ra_ap_ide_db::base_db::Crate, file: ra_ap_vfs::FileId) -> Vec<ra_ap_hir::Module> {
    // The list is the same under every cfg (a flip does not run it again), so under one a module of it may not be in the map in force: gated modules are
    // not asked about, and the map is not asked for what it does not have.
    let mut modules: Vec<ra_ap_hir::Module> = ra_ap_hir_def::nameres::modules_in_file_of(db, krate, file)
        .into_iter()
        .filter(|id| id.def_map(db).try_module_data(db, *id).is_some())
        .map(ra_ap_hir::Module::from)
        .collect();
    let mut at = 0;
    while at < modules.len() {
        let inside: Vec<_> = modules[at]
            .children(db)
            .filter(|child| matches!(child.definition_source(db).value, ra_ap_hir::ModuleSource::Module(_)))
            .collect();
        for child in inside {
            if !modules.contains(&child) {
                modules.push(child);
            }
        }
        at += 1;
    }
    modules
}

/// What `modules` declare, as [`declared_in`] says it for the modules of a crate.
#[instrument(level = "debug", skip(db, modules))]
#[hotpath::measure]
pub(super) fn declared_in_modules(db: &RootDatabase, modules: Vec<ra_ap_hir::Module>) -> Vec<ModuleDef> {
    let mut found = Vec::new();
    for module in modules {
        found.extend(module.declarations(db));
        for implementation in module.impl_defs(db) {
            found.extend(implementation.items(db).into_iter().map(associated));
        }
    }
    let traits: Vec<_> = found
        .iter()
        .filter_map(|definition| match definition {
            ModuleDef::Trait(declared) => Some(*declared),
            _ => None,
        })
        .collect();
    for declared in traits {
        found.extend(declared.items(db).into_iter().map(associated));
    }
    found
}

fn associated(item: AssocItem) -> ModuleDef {
    match item {
        AssocItem::Function(function) => ModuleDef::Function(function),
        AssocItem::Const(constant) => ModuleDef::Const(constant),
        AssocItem::TypeAlias(alias) => ModuleDef::TypeAlias(alias),
    }
}
