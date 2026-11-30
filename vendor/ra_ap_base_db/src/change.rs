//! Defines a unit of change that can applied to the database to get the next
//! state. Changes are transactional.

use std::fmt;

use rustc_hash::FxHashSet;
use salsa::{Durability, Setter as _};
use triomphe::Arc;
use vfs::FileId;

use crate::{
    CrateGraphBuilder, CratesIdMap, LibraryRoots, LocalRoots, SourceDatabase, SourceRoot,
    SourceRootId,
};

/// Encapsulate a bunch of raw `.set` calls on the database.
#[derive(Default)]
pub struct FileChange {
    pub roots: Option<Vec<SourceRoot>>,
    pub files_changed: Vec<(FileId, Option<String>)>,
    pub crate_graph: Option<CrateGraphBuilder>,
}

impl fmt::Debug for FileChange {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = fmt.debug_struct("Change");
        if let Some(roots) = &self.roots {
            d.field("roots", roots);
        }
        if !self.files_changed.is_empty() {
            d.field("files_changed", &self.files_changed.len());
        }
        if self.crate_graph.is_some() {
            d.field("crate_graph", &self.crate_graph);
        }
        d.finish()
    }
}

impl FileChange {
    pub fn set_roots(&mut self, roots: Vec<SourceRoot>) {
        self.roots = Some(roots);
    }

    pub fn change_file(&mut self, file_id: FileId, new_text: Option<String>) {
        self.files_changed.push((file_id, new_text))
    }

    pub fn set_crate_graph(&mut self, graph: CrateGraphBuilder) {
        self.crate_graph = Some(graph);
    }

    pub fn apply(self, db: &mut dyn SourceDatabase) -> Option<CratesIdMap> {
        let _p = tracing::info_span!("FileChange::apply").entered();
        if let Some(roots) = self.roots {
            let mut local_roots = FxHashSet::default();
            let mut library_roots = FxHashSet::default();
            for (idx, root) in roots.into_iter().enumerate() {
                let root_id = SourceRootId(idx as u32);
                if root.is_library {
                    library_roots.insert(root_id);
                } else {
                    local_roots.insert(root_id);
                }
                let durability = source_root_durability(&root);
                for file_id in root.iter() {
                    db.set_file_source_root_with_durability(file_id, root_id, durability);
                }

                db.set_source_root_with_durability(root_id, Arc::new(root), durability);
            }
            // Salsa does not compare a new input with the old one.
            let local = LocalRoots::get(db);
            if *local.roots(db) != local_roots {
                local.set_roots(db).to(local_roots);
            }
            let library = LibraryRoots::get(db);
            if *library.roots(db) != library_roots {
                library.set_roots(db).to(library_roots);
            }
        }

        for (file_id, text) in self.files_changed {
            let source_root_id = db.file_source_root(file_id);
            let source_root = db.source_root(source_root_id.source_root_id(db));

            let durability = file_text_durability(&source_root.source_root(db));
            // XXX: can't actually remove the file, just reset the text
            let text = text.unwrap_or_default();
            db.set_file_text_with_durability(file_id, &text, durability)
        }

        if let Some(crate_graph) = self.crate_graph {
            return Some(crate_graph.set_in_db(db));
        }
        None
    }
}

/// The durability of a source root, and of which root a file is in.
///
/// Neither is the lowest. The lowest is the cfg of the crates of the project, which a cfg context writes for every flip, and what
/// salsa verifies after a write is the memos that read an input of that durability or lower: with the text of the project's files
/// at the lowest too, a flip made every memo of every local file out of date, the trees, id maps and macro arguments among them,
/// none of which read a cfg. A file of the project is edited between runs, and written at its root's durability, as every write of
/// a file's text must be (see [`file_text_durability_of`]): a write below what a memo was made at is not seen by it.
fn source_root_durability(_source_root: &SourceRoot) -> Durability {
    Durability::MEDIUM
}

fn file_text_durability(source_root: &SourceRoot) -> Durability {
    if source_root.is_library { Durability::HIGH } else { Durability::MEDIUM }
}

/// The durability the text of `file_id` has to be written at: its source root's. Every write of a file's text uses this one, or
/// a higher durability, and never a lower one.
///
/// A file that no source root holds yet is written at the durability of a file of the project, which is no lower than anything made from
/// it could have assumed: a write above what a memo assumed is seen by it, and one below is not.
pub fn file_text_durability_of(db: &dyn crate::SourceDatabase, file_id: vfs::FileId) -> Durability {
    match db.try_file_source_root(file_id) {
        Some(root) => file_text_durability(&db.source_root(root.source_root_id(db)).source_root(db)),
        None => Durability::MEDIUM,
    }
}
