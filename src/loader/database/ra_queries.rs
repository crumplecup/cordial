//! A source root, asked one path or one file at a time.
//!
//! What finds the file at a path, or the path of a file, in the roots of the database asks through
//! [`file_in_root`] and [`path_in_root`]: a query per root and path, and per root and file. The asker depends on the
//! answer it was given and not on the root's whole set of files, so a root that gains or loses a file (a generated
//! file whose directory name changes between two builds of a dependency) runs again what asked about that file, and
//! what ran again to the same answer stops the change there. A root asked as a whole makes everything that looked
//! anything up in it run again.

use ra_ap_vfs::{FileId, VfsPath};

use ra_ap_ide_db::base_db::{self, SourceDatabase, SourceRootId};

/// A root and a path, for the query that says which file the root holds there. One value, so that the query has no
/// arguments of its own to intern: what a saved state holds of it is this.
#[salsa::interned(revisions = usize::MAX, persist)]
pub struct RootPathKey<'db> {
    pub root: u32,
    #[returns(ref)]
    pub path: VfsPath,
}

/// A root and a file, for the query that says at which path the root holds the file.
#[salsa::interned(revisions = usize::MAX, persist)]
pub struct RootFileKey<'db> {
    pub root: u32,
    pub file: FileId,
}

/// The file the root holds at the path, if it holds one there.
#[salsa::tracked(persist, returns(copy))]
pub fn file_in_root<'db>(db: &'db dyn SourceDatabase, key: RootPathKey<'db>) -> Option<FileId> {
    let input = db.source_root(SourceRootId(*key.root(db)));
    input.source_root(db).file_for_path(key.path(db)).copied()
}

/// The path at which the root holds the file, if it holds it.
#[salsa::tracked(persist, returns(ref))]
pub fn path_in_root<'db>(db: &'db dyn SourceDatabase, key: RootFileKey<'db>) -> Option<VfsPath> {
    let input = db.source_root(SourceRootId(*key.root(db)));
    input.source_root(db).path_for_file(&key.file(db)).cloned()
}

/// A file, for the queries that say something of the crates of its source root.
#[salsa::interned(revisions = usize::MAX, persist)]
pub struct FileKey<'db> {
    pub file: FileId,
}

/// A file and a crate.
#[salsa::interned(revisions = usize::MAX, persist)]
pub struct FileCrateKey<'db> {
    pub file: FileId,
    pub krate: base_db::Crate,
}

/// The crate whose root file is `file`, if one is.
///
/// What asks which crates a file is in depends on the list of every crate of its source root, and a package with a test target for each of
/// its tests (cordial has 359) gains a crate to the list for each new one: the list is not what it was, and everything that read it, the
/// facts of every function of the package, is asked again. What these queries answer is what a reader needs of the list, so that a
/// crate that is added changes none of them for the files it is not about, and what asked them stops there.
///
/// Persisted, so that what is saved of what asked depends on this answer and not on the table it is read from.
#[salsa::tracked(persist, returns(copy))]
pub fn crate_rooted_at_file<'db>(
    db: &'db dyn SourceDatabase,
    key: FileKey<'db>,
) -> Option<base_db::Crate> {
    let file = key.file(db);
    base_db::all_crates(db)
        .iter()
        .copied()
        .find(|krate| krate.data(db).root_file_id == *file)
}

/// Whether the source root of `file` holds more than one crate: whether the description of what is in the file names its crate.
#[salsa::tracked(persist, returns(copy))]
fn shares_root<'db>(db: &'db dyn SourceDatabase, key: FileKey<'db>) -> bool {
    base_db::relevant_crates(db, *key.file(db)).len() >= 2
}

/// Whether the source root of `file` holds `krate`.
#[salsa::tracked(persist, returns(copy))]
fn has_crate<'db>(db: &'db dyn SourceDatabase, key: FileCrateKey<'db>) -> bool {
    base_db::relevant_crates(db, *key.file(db)).contains(key.krate(db))
}

/// Whether the source root of a file contains several crates.
pub(super) fn file_shares_root(db: &dyn SourceDatabase, file: FileId) -> bool {
    shares_root(db, FileKey::new(db, file))
}
/// Whether the source root of a file contains a crate.
pub(super) fn root_has_crate(db: &dyn SourceDatabase, file: FileId, krate: base_db::Crate) -> bool {
    has_crate(db, FileCrateKey::new(db, file, krate))
}
/// A crate rooted at this file.
pub(super) fn crate_rooted_at(db: &dyn SourceDatabase, file: FileId) -> Option<base_db::Crate> {
    crate_rooted_at_file(db, FileKey::new(db, file))
}
/// Files that supply the modules of a crate's current definition map.
pub(super) fn module_files_of(db: &dyn SourceDatabase, krate: base_db::Crate) -> Vec<FileId> {
    ra_ap_hir_def::nameres::crate_def_map(db, krate)
        .modules()
        .filter_map(|(_, data)| data.origin.file_id().map(|file| file.file_id(db)))
        .collect()
}
/// Modules in one file, with an answer that can stop changes from unrelated modules.
#[salsa::tracked(persist, returns(ref))]
fn modules_in_file<'db>(
    db: &'db dyn SourceDatabase,
    key: FileCrateKey<'db>,
) -> Vec<ra_ap_hir_def::ModuleId> {
    ra_ap_hir_def::nameres::crate_def_map(db, *key.krate(db))
        .modules_for_file(db, *key.file(db))
        .collect()
}
pub(super) fn modules_in_file_of(
    db: &dyn SourceDatabase,
    krate: base_db::Crate,
    file: FileId,
) -> Vec<ra_ap_hir_def::ModuleId> {
    modules_in_file(db, FileCrateKey::new(db, file, krate)).clone()
}
/// The crate owning a module or include in this file, with closer root directories first.
pub(super) fn first_crate_of_file(db: &dyn SourceDatabase, file: FileId) -> Option<base_db::Crate> {
    first_crate_with_file(db, FileKey::new(db, file))
}
#[salsa::tracked(persist, returns(copy))]
fn first_crate_with_file<'db>(
    db: &'db dyn SourceDatabase,
    key: FileKey<'db>,
) -> Option<base_db::Crate> {
    let file = *key.file(db);
    let mut candidates = base_db::relevant_crates(db, file).to_vec();
    candidates.sort_by_key(|krate| {
        std::cmp::Reverse(
            path_in_root(
                db,
                RootFileKey::new(
                    db,
                    db.file_source_root(krate.data(db).root_file_id)
                        .source_root_id(db)
                        .0,
                    krate.data(db).root_file_id,
                ),
            )
            .as_ref()
            .and_then(|path| path.as_path())
            .map_or(0, |path| path.as_str().len()),
        )
    });
    candidates.into_iter().find(|krate| {
        !modules_in_file(db, FileCrateKey::new(db, file, *krate)).is_empty()
            || ra_ap_hir_def::include_macro_invoc(db, *krate)
                .values()
                .flat_map(|calls| calls.iter())
                .any(|(_, included)| included.file_id(db) == file)
    })
}
/// Source-root membership without asking RA to read a missing input.
pub(super) fn source_root_of(
    db: &ra_ap_ide_db::RootDatabase,
    file: FileId,
) -> Option<SourceRootId> {
    db.files()
        .source_root_inputs()
        .into_iter()
        .find_map(|(id, input)| input.source_root(db).path_for_file(&file).map(|_| id))
}

/// Local declaration keys used by Cordial's context retirement and diagnostics.
pub(super) fn crate_declared_query_keys(
    db: &mut dyn SourceDatabase,
    krate: base_db::Crate,
) -> Vec<salsa::Id> {
    use ra_ap_hir_def::ModuleDefId;
    use salsa::plumbing::AsId;
    let map = ra_ap_hir_def::nameres::crate_def_map(db, krate);
    let mut keys = Vec::new();
    for (id, data) in map.modules() {
        keys.push(id.as_id());
        keys.extend(data.scope.declarations().filter_map(|def| match def {
            ModuleDefId::ModuleId(id) => Some(id.as_id()),
            ModuleDefId::FunctionId(id) => Some(id.as_id()),
            ModuleDefId::AdtId(id) => Some(id.as_id()),
            ModuleDefId::EnumVariantId(id) => Some(id.as_id()),
            ModuleDefId::ConstId(id) => Some(id.as_id()),
            ModuleDefId::StaticId(id) => Some(id.as_id()),
            ModuleDefId::TraitId(id) => Some(id.as_id()),
            ModuleDefId::TypeAliasId(id) => Some(id.as_id()),
            ModuleDefId::MacroId(id) => Some(id.as_id()),
            ModuleDefId::BuiltinType(_) => None,
        }));
        keys.extend(data.scope.impls().map(|id| id.as_id()));
        keys.extend(data.scope.builtin_derive_impls().map(|id| id.as_id()));
        keys.extend(data.scope.unnamed_consts().map(|id| id.as_id()));
        keys.extend(data.scope.extern_blocks().map(|id| id.as_id()));
        keys.extend(data.scope.all_macro_calls().map(|id| id.as_id()));
    }
    keys.extend(salsa::Database::tracked_output_keys(db, &keys));
    keys
}
