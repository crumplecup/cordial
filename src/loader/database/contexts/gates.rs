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
    /// The name of the module when the item is `mod name;`: the file the module is in is gated by it, and has no gate of its own.
    #[serde(default)]
    pub(super) module_file: Option<String>,
}

/// What a `cfg_attr` adds when its predicate holds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum AttrAdded {
    /// A derive of these traits, by the last name of each path.
    Derive(Vec<String>),
    /// Another attribute, by the last name of its path.
    Attribute(String),
}

/// A `cfg_attr`: the atoms its predicate names, and what it adds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct CfgAttrEffect {
    pub(super) atoms: BTreeSet<String>,
    pub(super) added: Vec<AttrAdded>,
}

/// The parts of `text` that are between commas that are not inside a bracket or a string.
fn split_top_level(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut in_string, mut escaped, mut start) = (Vec::new(), 0_i32, false, false, 0);
    for (at, character) in text.char_indices() {
        if in_string {
            match (escaped, character) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The last name of a path as written: `serde::Serialize` is `Serialize`.
fn last_name(path: &str) -> &str {
    path.trim().rsplit("::").next().unwrap_or("").trim()
}

/// What the attributes of a `cfg_attr(predicate, attributes..)` written as `text` are, past the predicate.
fn attributes_added(text: &str) -> Vec<AttrAdded> {
    let Some(open) = text.find('(') else { return Vec::new() };
    let Some(close) = text.rfind(')') else { return Vec::new() };
    if close <= open {
        return Vec::new();
    }
    split_top_level(&text[open + 1..close])
        .into_iter()
        .skip(1)
        .map(str::trim)
        .filter(|attribute| !attribute.is_empty())
        .map(|attribute| {
            let name_end = attribute.find('(').unwrap_or(attribute.len());
            let name = last_name(&attribute[..name_end]);
            if name == "derive" {
                let inner = attribute.get(name_end + 1..attribute.rfind(')').unwrap_or(attribute.len())).unwrap_or("");
                AttrAdded::Derive(split_top_level(inner).into_iter().map(last_name).filter(|name| !name.is_empty()).map(str::to_owned).collect())
            } else {
                AttrAdded::Attribute(name.to_owned())
            }
        })
        .collect()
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
    /// What each `cfg_attr` adds when its predicate holds: a derive adds items that no gate has, and what calls them names them.
    pub(super) cfg_attr_effects: Vec<CfgAttrEffect>,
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
        for meta in tree.syntax().descendants().filter_map(ast::CfgAttrMeta::cast) {
            let Some(predicate) = meta.cfg_predicate() else { continue };
            let predicate = CfgExpr::parse_from_ast(predicate);
            let mut atoms = BTreeSet::new();
            spell_atoms(&predicate, &mut atoms);
            gates.atoms.extend(atoms.iter().cloned());
            gates.cfg_attr_effects.push(CfgAttrEffect { atoms, added: attributes_added(&meta.syntax().text().to_string()) });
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
                module_file: ast::Module::cast(host.clone())
                    .filter(|module| module.item_list().is_none())
                    .and_then(|module| ra_ap_syntax::ast::HasName::name(&module))
                    .map(|name| name.text().to_string()),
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

