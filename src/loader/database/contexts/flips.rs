//! Which gated code a context switches, and which names that touches.
//!
//! A function's facts can differ between two contexts only if something it
//! depends on is switched by the cfg change. Comparing every gate's composed
//! predicate under the ordinary cfg set and under the context's finds exactly
//! the gates that flip. A function needs its own facts in the context only when
//! it sits inside a flipped gate, holds one, or mentions a name a flipped gate
//! defines, imports or uses.

use ra_ap_syntax::{AstNode, SyntaxNode, ast, ast::HasName};
use std::collections::BTreeSet;
use tracing::instrument;

/// Which names of a flipped gate make the code that mentions them relevant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::loader::database) enum Reach {
    /// Every name written in the gate: the code that mentions any of them.
    Written,
    /// What other code sees of the gate: for a gated function, its own name.
    Seen,
    /// What the gate defines for other crates: the names of the items, fields, variants and methods inside it,
    /// and for an `impl` or a `use` the names its header writes (what it adds to, or brings in), and not what
    /// the bodies it holds use.
    Defined,
}

/// The names a gate on `host` makes relevant to the code that mentions them.
///
/// A gated function is there or not, and what other code sees of it is its name: what its own body
/// calls or declares changes nothing for them. Any other gated item (an `impl`, a `use`, a type, a
/// module) can change what the names it writes mean, so every name written in it counts.
#[instrument(level = "trace", skip_all)]
pub(super) fn host_names(host: &SyntaxNode, reach: Reach) -> BTreeSet<String> {
    if reach == Reach::Defined {
        return defined_names(host);
    }
    if reach == Reach::Seen
        && let Some(function) = ast::Fn::cast(host.clone())
    {
        return function
            .name()
            .map(|name| name.text().to_string())
            .into_iter()
            .collect();
    }
    host.descendants()
        .filter_map(|node| {
            ast::Name::cast(node.clone())
                .map(|name| name.text().to_string())
                .or_else(|| ast::NameRef::cast(node).map(|name| name.text().to_string()))
        })
        .collect()
}

/// The names a gate on `host` defines for other crates: see [`Reach::Defined`].
fn defined_names(host: &SyntaxNode) -> BTreeSet<String> {
    use ra_ap_syntax::SyntaxKind;
    let mut names: BTreeSet<String> = BTreeSet::new();
    // What other code reaches of a gated module is the module's own name: what is inside is reached through it, and a file that does not say
    // the name does not reach it (the contents of a `#[cfg(test)] mod tests` are all names, and the commonest of them are in every file). A macro
    // that is defined inside is reached by its own name too, since `macro_use` and `macro_export` take it out of the module. A gated function is
    // reached by its name, and not by the items inside its body.
    if let Some(module) = ast::Module::cast(host.clone()) {
        names.extend(module.name().map(|name| name.text().to_string()));
        names.extend(
            host.descendants()
                .filter(|node| node.kind() == SyntaxKind::MACRO_RULES)
                .filter_map(|node| node.children().find_map(ast::Name::cast))
                .map(|name| name.text().to_string()),
        );
        return names;
    }
    if let Some(function) = ast::Fn::cast(host.clone()) {
        names.extend(function.name().map(|name| name.text().to_string()));
        return names;
    }
    // What is named in the header of an `impl` (the type and the trait it is for) or in a `use`.
    if let Some(implementation) = ast::Impl::cast(host.clone()) {
        for part in [
            implementation.self_ty().map(|ty| ty.syntax().clone()),
            implementation.trait_().map(|ty| ty.syntax().clone()),
        ]
        .into_iter()
        .flatten()
        {
            names.extend(
                part.descendants()
                    .filter_map(ast::NameRef::cast)
                    .map(|name| name.text().to_string()),
            );
        }
    } else if ast::Use::can_cast(host.kind()) {
        // The names a `use` binds: each leaf's rename, or the last name of its path (the one before `self`), and
        // not the path to it. A glob binds names it does not say.
        for tree in host.descendants().filter_map(ast::UseTree::cast) {
            if tree.use_tree_list().is_some() || tree.star_token().is_some() {
                continue;
            }
            let renamed = tree
                .rename()
                .and_then(|rename| rename.name())
                .map(|name| name.text().to_string());
            let last = tree.path().and_then(|path| {
                let segment = path.segment()?;
                let name = segment.name_ref()?.text().to_string();
                if name == "self" {
                    return path
                        .qualifier()?
                        .segment()?
                        .name_ref()
                        .map(|name| name.text().to_string());
                }
                Some(name)
            });
            names.extend(
                renamed
                    .or(last)
                    .filter(|name| !matches!(name.as_str(), "self" | "super" | "crate")),
            );
        }
    }
    // The items, fields, variants and methods inside, which are named by their `Name` child.
    names.extend(
        host.descendants()
            .filter_map(ast::Name::cast)
            .filter(|name| {
                name.syntax().parent().is_some_and(|parent| {
                    ast::Item::can_cast(parent.kind())
                        || matches!(
                            parent.kind(),
                            SyntaxKind::RECORD_FIELD
                                | SyntaxKind::VARIANT
                                | SyntaxKind::CONST_PARAM
                        )
                })
            })
            .map(|name| name.text().to_string()),
    );
    names
}

