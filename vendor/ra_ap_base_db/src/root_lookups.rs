//! A source root, asked one path or one file at a time.
//!
//! What finds the file at a path, or the path of a file, in the roots of the database asks through
//! [`file_in_root`] and [`path_in_root`]: a query per root and path, and per root and file. The asker depends on the
//! answer it was given and not on the root's whole set of files, so a root that gains or loses a file (a generated
//! file whose directory name changes between two builds of a dependency) runs again what asked about that file, and
//! what ran again to the same answer stops the change there. A root asked as a whole makes everything that looked
//! anything up in it run again.

use vfs::{FileId, VfsPath};

use crate::{SourceDatabase, SourceRootId};

/// A root and a path, for the query that says which file the root holds there. One value, so that the query has no
/// arguments of its own to intern: what a saved state holds of it is this.
#[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, persist)]
pub struct RootPathKey {
    pub root: u32,
    #[returns(ref)]
    pub path: VfsPath,
}

/// A root and a file, for the query that says at which path the root holds the file.
#[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, persist)]
pub struct RootFileKey {
    pub root: u32,
    pub file: FileId,
}

/// A source root, for the query that says whether it is one of the workspace's own.
#[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, persist)]
pub struct RootKey {
    pub root: u32,
}

/// Whether the root is one of the workspace's own (see [`crate::LocalRoots`]), asked of one root: what orders the roots it looks a path up in
/// by it depends on the answer for each root it asked about, and not on the set of every root, which a package added to the workspace changes.
#[salsa::tracked(persist, returns(copy))]
pub fn root_is_local(db: &dyn SourceDatabase, key: RootKey) -> bool {
    crate::LocalRoots::get(db).roots(db).contains(&SourceRootId(*key.root(db)))
}

/// The file the root holds at the path, if it holds one there.
#[salsa::tracked(persist, returns(copy))]
pub fn file_in_root(db: &dyn SourceDatabase, key: RootPathKey) -> Option<FileId> {
    let input = db.source_root(SourceRootId(*key.root(db)));
    input.source_root(db).file_for_path(key.path(db)).copied()
}

/// The path at which the root holds the file, if it holds it.
#[salsa::tracked(persist, returns(ref))]
pub fn path_in_root(db: &dyn SourceDatabase, key: RootFileKey) -> Option<VfsPath> {
    let input = db.source_root(SourceRootId(*key.root(db)));
    input.source_root(db).path_for_file(&key.file(db)).cloned()
}

/// A file, for the queries that say something of the crates of its source root.
#[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, persist)]
pub struct FileKey {
    pub file: FileId,
}

/// A file and a crate.
#[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, persist)]
pub struct FileCrateKey {
    pub file: FileId,
    pub krate: crate::Crate,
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
pub fn crate_rooted_at_file(db: &dyn SourceDatabase, key: FileKey) -> Option<crate::Crate> {
    let file = key.file(db);
    let table = crate::root_files(db, crate::AllCrates::get(db));
    let at = table.binary_search_by_key(&file.index(), |(root, _)| *root).ok()?;
    Some(table[at].1)
}

/// Whether the source root of `file` holds more than one crate: whether the description of what is in the file names its crate.
#[salsa::tracked(persist, returns(copy))]
pub fn file_shares_root(db: &dyn SourceDatabase, key: FileKey) -> bool {
    crate::relevant_crates(db, *key.file(db)).len() >= 2
}

/// Whether the source root of `file` holds `krate`.
#[salsa::tracked(persist, returns(copy))]
pub fn root_has_crate(db: &dyn SourceDatabase, key: FileCrateKey) -> bool {
    crate::relevant_crates(db, *key.file(db)).contains(key.krate(db))
}
