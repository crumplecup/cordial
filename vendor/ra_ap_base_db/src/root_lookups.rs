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
