//! The gates of a file, read once from its text and shared by everything that asks.
//!
//! The planning scan and each context's walk both need what a file's `cfg` attributes say: the
//! clauses that make each gated item active, and which names a gate defines or uses. That is a
//! function of the file's text alone, and a context's copy of a file has its original's text, so
//! it is read once from the original (not once more for every copy of it in every context). It is
//! a query of the database, so an edit to the file reads it again.

use super::flips::Reach;
use super::plan::{Clause, clauses, guard};
use crate::loader::database::edition::edition_of;
use crate::loader::database::item_key::{self, ItemKey};
use crate::loader::database::queries::SemanticDatabase;
use ra_ap_cfg::CfgExpr;
use ra_ap_hir::attach_db;
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, SourceFile, TextRange, ast};
use ra_ap_vfs::FileId;
use std::collections::BTreeSet;
use tracing::instrument;

/// A `#[cfg(..)]` gate: the item it is on, the predicate composed with those of everything around
/// it, and the names written inside it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct CfgHost {
    pub(super) range: TextRange,
    pub(super) predicate: CfgExpr,
    /// Every name written in it.
    pub(super) written: BTreeSet<String>,
    /// The names other code sees of it.
    pub(super) seen: BTreeSet<String>,
    /// The names it defines for other crates (see `Reach::Defined`).
    pub(super) defined: BTreeSet<String>,
}

/// What a file's attributes say about its gates.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct FileGates {
    /// The clauses each attribute's item is active under, each list once.
    pub(super) clause_sets: BTreeSet<Vec<Clause>>,
    /// The items a `cfg` attribute is on.
    pub(super) cfg_hosts: Vec<CfgHost>,
    /// Every cfg atom a `cfg` or `cfg_attr` predicate in the file names, as a context key spells it.
    pub(super) atoms: BTreeSet<String>,
    /// The atoms a `cfg_attr` predicate names: what an attribute adds, a derive for one, makes items that no gate has.
    pub(super) cfg_attr_atoms: BTreeSet<String>,
    /// The names of the macros a file defines, when it writes `cfg` inside a macro's tokens: what a macro makes under a cfg is no
    /// gate of the file that calls it, and the calls are known by the macro's name.
    pub(super) cfg_macros: BTreeSet<String>,
    /// Whether a gate is on a glob `use`, which brings in names that the file does not say.
    pub(super) binds_unnamed: bool,
    /// Every identifier in the file's code, in a token tree as much as outside one: what it can mention. Not
    /// what is in a comment or a string.
    pub(super) idents: BTreeSet<String>,
    /// Whether the file reads the cfg some way its predicates do not say (`cfg!`) or moves where a
    /// module's file is (`include!`, `#[path]`): what it names is then not all it depends on.
    pub(super) opaque: bool,
}

impl FileGates {
    /// The gates `tree` has.
    #[instrument(level = "debug", skip_all)]
    #[hotpath::measure(impl_type = "FileGates")]
    fn of(tree: &SourceFile) -> Self {
        let text = tree.syntax().to_string();
        let mut gates = Self {
            idents: tree
                .syntax()
                .descendants_with_tokens()
                .filter_map(ra_ap_syntax::NodeOrToken::into_token)
                .filter(|token| token.kind() == ra_ap_syntax::SyntaxKind::IDENT)
                .map(|token| token.text().to_owned())
                .collect(),
            opaque: text.contains("cfg!") || text.contains("include!") || text.contains("#[path"),
            ..Self::default()
        };
        for predicate in tree
            .syntax()
            .descendants()
            .filter_map(ast::CfgAttrMeta::cast)
            .filter_map(|meta| meta.cfg_predicate())
        {
            let predicate = CfgExpr::parse_from_ast(predicate);
            spell_atoms(&predicate, &mut gates.atoms);
            spell_atoms(&predicate, &mut gates.cfg_attr_atoms);
        }
        // A `cfg` written in the tokens of a macro (its body, or what a call is given) is read when the macro is expanded: no gate says
        // so, and what the file makes is not what it says. The file is read in every context, and what calls its macros is too.
        let in_tokens = tree
            .syntax()
            .descendants_with_tokens()
            .filter_map(ra_ap_syntax::NodeOrToken::into_token)
            .any(|token| {
                token.kind() == ra_ap_syntax::SyntaxKind::IDENT
                    && matches!(token.text(), "cfg" | "cfg_attr")
                    && token.parent_ancestors().any(|node| node.kind() == ra_ap_syntax::SyntaxKind::TOKEN_TREE)
            });
        if in_tokens {
            gates.opaque = true;
            gates.cfg_macros = tree
                .syntax()
                .descendants()
                .filter(|node| node.kind() == ra_ap_syntax::SyntaxKind::MACRO_RULES)
                .filter_map(|node| {
                    node.children_with_tokens()
                        .filter_map(ra_ap_syntax::NodeOrToken::into_node)
                        .find_map(ast::Name::cast)
                        .map(|name| name.text().to_string())
                })
                .collect();
        }
        for attr in tree.syntax().descendants().filter_map(ast::Attr::cast) {
            let Some(host) = attr.syntax().parent() else {
                continue;
            };
            let predicate = guard(&host);
            spell_atoms(&predicate, &mut gates.atoms);
            gates.clause_sets.insert(clauses(&predicate, false));
            if !matches!(attr.meta(), Some(ast::Meta::CfgMeta(_))) {
                continue;
            }
            if ast::Use::cast(host.clone()).is_some_and(|item| {
                item.syntax().descendants().filter_map(ast::UseTree::cast).any(|tree| tree.star_token().is_some())
            }) {
                gates.binds_unnamed = true;
            }
            let (written, seen) = (
                super::flips::host_names(&host, Reach::Written),
                super::flips::host_names(&host, Reach::Seen),
            );
            gates.cfg_hosts.push(CfgHost {
                range: host.text_range(),
                predicate,
                written,
                seen,
                defined: super::flips::host_names(&host, Reach::Defined),
            });
        }
        gates
    }
}

/// Add the atoms `expr` names to `into`, spelled as a context key spells them.
fn spell_atoms(expr: &CfgExpr, into: &mut BTreeSet<String>) {
    match expr {
        CfgExpr::Invalid => {}
        CfgExpr::Atom(atom) => {
            into.insert(super::spell(atom));
        }
        CfgExpr::All(parts) | CfgExpr::Any(parts) => {
            for part in parts.iter() {
                spell_atoms(part, into);
            }
        }
        CfgExpr::Not(inner) => spell_atoms(inner, into),
    }
}

/// The gates of the file `scope` describes, read from its text.
#[salsa::tracked(persist, returns(ref))]
#[instrument(level = "debug", skip(db, scope))]
#[hotpath::measure]
fn gates_in<'db>(db: &'db dyn SemanticDatabase, scope: ItemKey<'db>) -> FileGates {
    let root = db.root_database();
    tracing::debug!(
        target: "cordial::semantic::gates",
        scope = %item_key::key_text(root, scope),
        "the gates of a file are read from its text"
    );
    attach_db(root, || {
        item_key::file_of_scope(root, &item_key::key_text(root, scope))
            .map_or_else(FileGates::default, |file| {
                FileGates::of(&edition_of(root, file).parse(root).tree())
            })
    })
}

/// The gates of `file`, which a context's copy shares with its original: ask for the original's.
#[instrument(level = "trace", skip(db))]
#[hotpath::measure]
pub(super) fn gates_of(db: &RootDatabase, file: FileId) -> Option<&FileGates> {
    let semantic: &dyn SemanticDatabase = db;
    Some(gates_in(semantic, item_key::file_scope(db, file)?))
}

