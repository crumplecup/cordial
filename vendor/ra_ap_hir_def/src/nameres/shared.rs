//! Which modules of a crate's map made before the next map can take as they are.
//!
//! A crate's map is made again whenever something it read changed (a flip writes its cfg), and most of it is what it was. A
//! module is **unaffected** when nothing that changed can reach what it is made of, and what rust-analyzer computes for it
//! (its scope, its items and everything keyed by their ids) can be the map before's.
//!
//! The files that changed are known to the loader, and this closes that set over what a module is made of, from the map
//! before:
//!
//! - a module of an affected file is affected, and so is one defined by a macro expansion;
//! - a module whose parent is affected is not for that reason, but the parent of an affected module is: its
//!   children and what it declares change with them;
//! - a module that imports a name from an affected module is affected (a glob counts: the names it brings in are
//!   in its scope, and each says where it came from);
//! - a module that defines a macro is affected, since an exported macro reaches the crate root, and so is one that
//!   inherits textual macro scope from an affected parent;
//! - a crate that exports procedural macros is affected whole, as its map holds data that belongs to the crate.
//!
//! Whatever is left is unaffected, and closed downward: an affected child makes its parent affected.

use base_db::SourceDatabase;
use rustc_hash::FxHashSet;

use crate::{HasModule as _, ModuleDefId, ModuleId, nameres::ModuleData, per_ns::PerNs};

/// Why a module is affected, as the first rule that reached it found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reason {
    /// Its file is one the tool says the copy cannot take as it is, or it is defined by a macro expansion.
    File,
    /// It defines a macro.
    Macro,
    /// The crate exports procedural macros.
    ProcMacro,
    /// It imports from this affected module.
    Import(ModuleId),
    /// This affected module is under it.
    Parent(ModuleId),
    /// It inherits textual macro scope from an affected parent.
    InheritedMacros,
    /// It calls macros, and a module that defines one is in a file that changed.
    MacroCall,
    /// It has something unresolved, which a name that is new in the crate may resolve.
    Unresolved,
    /// It no longer exists, so what the map made before holds of it cannot be read.
    Gone,
    /// It read a module of another crate that is not what it was.
    External,
}

/// Whether the module `id` defines a macro, `data` being its. A `macro_rules!` is in the textual macro scope and not among the declarations, and a module's scope holds what
/// its parent had when it was declared with what it defines: its own are the ones whose module it is. Not the ones the parent does not have: what `macro_use` brings out of a
/// module is in the parent's scope too, and the module that defines it was not said to.
pub(super) fn defines_macro(db: &dyn SourceDatabase, id: ModuleId, data: &ModuleData) -> bool {
    data.scope.legacy_macros().any(|(_, macros)| macros.iter().any(|mac| mac.module(db) == id))
        || data.scope.declarations().any(|def| matches!(def, ModuleDefId::MacroId(_)))
}

/// What of what a file says of macros is not what it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MacroChange {
    /// Nothing.
    Same,
    /// The cfgs, and so perhaps which definitions are in force.
    Cfgs,
    /// What is written, or there is nothing it said before.
    Written,
}

/// Close what is affected over what `map` is made of: from the modules in the files in `directly`, through the
/// imports, the parents and the macros of the finished map.
pub(super) fn close_over(
    db: &dyn SourceDatabase,
    modules: &rustc_hash::FxHashMap<ModuleId, &ModuleData>,
    directly: &FxHashSet<base_db::FileId>,
    is_proc_macro: bool,
    reads: &super::previous::Reads,
    gone: &FxHashSet<ModuleId>,
    macros_changed: impl Fn(crate::EditionedFileId) -> MacroChange,
) -> rustc_hash::FxHashMap<ModuleId, Reason> {
    let mut why: rustc_hash::FxHashMap<ModuleId, Reason> = rustc_hash::FxHashMap::default();
    for id in gone {
        why.insert(*id, Reason::Gone);
    }
    for id in &reads.external_changed {
        why.entry(*id).or_insert(Reason::External);
    }
    if is_proc_macro {
        for id in modules.keys() {
            why.entry(*id).or_insert(Reason::ProcMacro);
        }
    }
    // What each module imports from.
    let mut imports: Vec<(ModuleId, Vec<ModuleId>)> = Vec::new();
    let mut macro_definition_changed = false;
    let mut calls_macros: Vec<ModuleId> = Vec::new();
    for (&id, &data) in modules {
        let own_file = data.definition_source_file_id().file_id().map(|file| file.file_id(db));
        if own_file.is_none_or(|file| directly.contains(&file)) {
            why.entry(id).or_insert(Reason::File);
        }
        // A macro defined here can be exported to the root, or reach modules declared after it. A `macro_rules!`
        // is in the textual macro scope and not among the declarations: a module's scope holds the macros its
        // parent had when it was declared and the ones it defines, so the ones the parent does not have are its own.
        if defines_macro(db, id, data) {
            let change = data.definition_source_file_id().file_id().map_or(MacroChange::Written, &macros_changed);
            // The definitions, and not the file: a file that changed beside them defines what it defined. A body that changed reaches the callers whether or not the file's
            // items changed, which a body is not among; a cfg reaches them when it changed which items the file has.
            macro_definition_changed |= change == MacroChange::Written || (change == MacroChange::Cfgs && matches!(why.get(&id), Some(Reason::File)));
            // What walking it would put outside of it is brought from the map before when it is taken (see `FromPrevious::brought_out`), when it says of macros what it said.
            // Not the table of derive helpers, which the map before does not keep by module: a module with attribute or derive calls is walked.
            let has_calls_with_helpers =
                data.scope.attr_macro_invocs().next().is_some() || data.scope.derive_macro_invocs().next().is_some() || data.scope.builtin_derive_impls().next().is_some();
            if has_calls_with_helpers || change != MacroChange::Same {
                why.entry(id).or_insert(Reason::Macro);
            }
        }
        if data.scope.all_macro_calls().next().is_some() {
            calls_macros.push(id);
        }
        let mut from: Vec<ModuleId> = Vec::new();
        for (_, per_ns) in data.scope.entries() {
            let PerNs { types, values, macros } = per_ns;
            let imported = types
                .filter(|item| item.import.is_some())
                .map(|item| item.def)
                .into_iter()
                .chain(values.filter(|item| item.import.is_some()).map(|item| item.def))
                .chain(macros.filter(|item| item.import.is_some()).map(|item| ModuleDefId::MacroId(item.def)));
            from.extend(imported.filter_map(|def| def.module(db)).filter(|module| *module != id));
        }
        imports.push((id, from));
    }
    // What the finished map cannot show: a macro that changed reaches every module that calls macros, and a name
    // that is new may resolve what was not resolved.
    if macro_definition_changed {
        for id in calls_macros {
            why.entry(id).or_insert(Reason::MacroCall);
        }
    }
    if why.values().any(|reason| matches!(reason, Reason::File)) {
        for id in &reads.unresolved {
            why.entry(*id).or_insert(Reason::Unresolved);
        }
    }
    loop {
        let before = why.len();
        for (importer, source) in reads.globs.iter().chain(&reads.locals) {
            if why.contains_key(source) {
                why.entry(*importer).or_insert(Reason::Import(*source));
            }
        }
        for (id, from) in &imports {
            if why.contains_key(id) {
                if let Some(parent) = modules[id].parent {
                    why.entry(parent).or_insert(Reason::Parent(*id));
                }
            } else if let Some(module) = from.iter().find(|module| why.contains_key(module)) {
                why.insert(*id, Reason::Import(*module));
            } else if let Some(parent) = modules[id].parent
                && why.contains_key(&parent)
                && modules[id].scope.legacy_macros().next().is_some()
            {
                why.insert(*id, Reason::InheritedMacros);
            }
        }
        if why.len() == before {
            break;
        }
    }
    why
}

/// Say, as an event, how many modules are affected and why, with a few of each reason.
pub(super) fn report(
    krate: base_db::Crate,
    previous_krate: base_db::Crate,
    modules: usize,
    why: &rustc_hash::FxHashMap<ModuleId, Reason>,
    shared: usize,
    path_of: &dyn Fn(ModuleId) -> String,
) {
    let mut counts = [0_u64; 10];
    let mut examples: [Vec<String>; 10] = Default::default();
    let mut ordered: Vec<(&ModuleId, &Reason)> = why.iter().collect();
    ordered.sort_by_key(|(id, _)| path_of(**id));
    for (id, reason) in ordered {
        let (slot, detail) = match reason {
            Reason::File => (0, String::new()),
            Reason::Macro => (1, String::new()),
            Reason::ProcMacro => (2, String::new()),
            Reason::Import(from) => (3, format!(" imports from {}", path_of(*from))),
            Reason::Parent(child) => (4, format!(" is above {}", path_of(*child))),
            Reason::InheritedMacros => (5, String::new()),
            Reason::MacroCall => (6, String::new()),
            Reason::Unresolved => (7, String::new()),
            Reason::Gone => (8, String::new()),
            Reason::External => (9, String::new()),
        };
        counts[slot] += 1;
        if examples[slot].len() < 3 {
            examples[slot].push(format!("{}{detail}", path_of(*id)));
        }
    }
    let names = ["file", "macro", "proc_macro", "import", "parent", "inherited_macros", "macro_call", "unresolved", "gone", "external"];
    let shown: Vec<String> = names
        .iter()
        .zip(&examples)
        .filter(|(_, found)| !found.is_empty())
        .map(|(name, found)| format!("{name}: {}", found.join("; ")))
        .collect();
    tracing::info!(
        target: "cordial::def_map",
        krate = %super::crate_label(krate),
        previous_krate = %super::crate_label(previous_krate),
        previous_of_another_crate = u64::from(krate != previous_krate),
        modules = modules as u64,
        affected_modules = why.len() as u64,
        shared_modules = shared as u64,
        affected_by_file = counts[0],
        affected_by_macro = counts[1],
        affected_by_proc_macro = counts[2],
        affected_by_import = counts[3],
        affected_by_parent = counts[4],
        affected_by_inherited_macros = counts[5],
        affected_by_macro_call = counts[6],
        affected_by_unresolved = counts[7],
        affected_by_gone = counts[8],
        affected_by_external = counts[9],
        examples = %shown.join(" | "),
        "which modules a copy of a crate takes from the original, and why the others are its own"
    );
}
