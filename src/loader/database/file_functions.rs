//! Which functions a file has, in the cfg in force.
//!
//! A saved query, so that salsa verifies it and a flip keeps it by what it read: a context reads again only the files whose answer can have changed. It takes no cfg and
//! no context, and holds no host state (see `docs/planning/saved-context-harvest.md`).

use ra_ap_hir::Semantics;
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, ast};
use tracing::instrument;

use super::populate::expanded_definition;
use super::queries::{FileKey, SemanticDatabase};
use super::types::identity;

/// A function written in a file, with the definition it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive_getters::Getters)]
pub struct WrittenFunction {
    /// Where the `fn` starts in the file's text.
    start: u32,
    /// Where it ends.
    end: u32,
    /// The definition it is: the same in every process of one state.
    id: crate::SemanticItemId,
    /// The function itself, which is a permanent id of the state's: what its facts are asked by when its description does not find it again.
    function: ra_ap_hir::Function,
    /// Whether it was found in what an attribute macro made of it, and not as written.
    expanded: bool,
}

/// Every function written in the file that has a definition, in the order they are written.
#[salsa::tracked(persist, returns(ref))]
#[instrument(level = "debug", skip(db, key))]
#[hotpath::measure]
pub(super) fn functions_of_file<'db>(db: &'db dyn SemanticDatabase, key: FileKey<'db>) -> Vec<WrittenFunction> {
    let root = db.root_database();
    let file = key.file(db);
    ra_ap_hir::attach_db(root, || {
        let sema = Semantics::new(root);
        let tree = sema.parse(sema.attach_first_edition(file));
        tree.syntax()
            .descendants()
            .filter_map(ast::Fn::cast)
            .filter_map(|function| {
                let (definition, expanded) = match sema.to_def(&function) {
                    Some(definition) => (definition, false),
                    None => (expanded_definition(&sema, &function)?, true),
                };
                let range = function.syntax().text_range();
                tracing::debug!(
                    target: "cordial::semantic::harvest",
                    function = %ast::HasName::name(&function).map_or_else(String::new, |name| name.text().to_string()),
                    found_by = if expanded { "the attribute macro's expansion" } else { "what is written" },
                    "a function of a file is found"
                );
                Some(WrittenFunction { start: range.start().into(), end: range.end().into(), id: identity(root, definition.into()), function: definition, expanded })
            })
            .collect()
    })
}

/// Read the native memo inside the session that constructed its file key.
#[instrument(level = "trace", skip(session, key))]
pub(super) fn functions_in_session<'db, 'brand>(
    session: &salsa::Session<'db, 'brand, dyn SemanticDatabase>,
    key: salsa::Branded<'db, 'brand, FileKey<'db>>,
) -> &'db [WrittenFunction] {
    functions_of_file::in_session(session, key)
}

/// [`functions_of_file`] of the file `path` names, for the tests of what it says and when it runs.
#[instrument(level = "debug", skip(db))]
pub fn functions_of_file_for_tests(db: &RootDatabase, file: ra_ap_vfs::FileId, path: &std::path::Path) -> Vec<WrittenFunction> {
    let semantic: &dyn SemanticDatabase = db;
    functions_of_file(semantic, FileKey::new(semantic, file, path.to_path_buf())).clone()
}
