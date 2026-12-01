//! Which files a context can change what is read of.
//!
//! A context writes its cfg into the crates, and everything a file says is read again in it. Most files say the same: a function that no
//! flipped gate holds, that is in no flipped gate and that mentions no name a flipped gate defines has the facts the ordinary build gave it,
//! and reading them to find that out is a walk of every memo of its file for each context (32 for each file of a crate the flip cannot
//! reach, and the memos of every file are read in every context). The gates of a file are a function of its text alone (see `gates`), so
//! which files a context can reach is known before a memo of any function is read.
//!
//! A file is read in a context when it holds a gate on an atom the context changes, a `cfg_attr` on one (which makes items no gate
//! has), a `cfg` in the tokens of a macro, or a way of reading the cfg that its gates do not say (`cfg!`, `include!`, `#[path]`); when
//! it mentions a name that a gate on such an atom defines for other code, or the name of a macro that makes things under a cfg;
//! or when a context was asked to resolve its attributes. A gate on a glob `use` reads everything. Any `cfg_attr` on an atom the context changes, anywhere, reads everything: what
//! a derive adds is a method that code calling it never names.

use super::gates::{AttrAdded, gates_of};
use crate::SemanticContextKey;
use ra_ap_hir::{Crate, attach_db};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::Crate as InputCrate;
use ra_ap_vfs::FileId;
use std::collections::{BTreeMap, BTreeSet};
use tracing::instrument;

/// Whether a context is read in the files that it cannot change, switched for a test that reads both ways.
static SKIP_UNREACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Read every file in every context (`false`), or only the files a context can change what is read of (`true`, the default).
pub fn skip_unreached_files(on: bool) {
    SKIP_UNREACHED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a source root holds `file`: what is asked of a file that none does is a panic, and nothing of it is known.
fn has_a_source_root(db: &RootDatabase, file: FileId) -> bool {
    ra_ap_ide_db::base_db::SourceDatabase::try_file_source_root(db, file).is_some()
}

/// The methods a derive adds, for the derives whose methods are known: what calls one names it. `None` for a derive that is not known, which
/// can add anything.
fn derived_methods(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "Debug" | "Display" => &["fmt"],
        "Clone" => &["clone", "clone_from"],
        "Copy" | "Eq" => &[],
        "PartialEq" => &["eq", "ne"],
        "Hash" => &["hash", "hash_slice"],
        "PartialOrd" => &["partial_cmp", "lt", "le", "gt", "ge"],
        "Ord" => &["cmp", "max", "min", "clamp"],
        "Default" => &["default"],
        "Serialize" => &["serialize"],
        "Deserialize" => &["deserialize"],
        "Arbitrary" => &["any", "any_where"],
        "Error" => &["source", "description", "cause", "fmt"],
        "From" => &["from"],
        "Into" => &["into"],
        "Deref" => &["deref"],
        "DerefMut" => &["deref_mut"],
        "AsRef" => &["as_ref"],
        _ => return None,
    })
}

/// Whether an attribute that a `cfg_attr` adds makes nothing that other code calls: a lint, documentation, a hint to the compiler, the
/// attribute that wraps a function in a span, or the helper of a derive.
fn adds_nothing_to_call(name: &str) -> bool {
    matches!(
        name,
        "allow" | "warn" | "deny" | "forbid" | "expect" | "doc" | "inline" | "track_caller" | "must_use" | "cold" | "rustfmt_skip" | "skip"
            | "deprecated" | "instrument" | "test" | "no_mangle" | "repr" | "global_allocator" | "automatically_derived" | "serde" | "default"
            | "error" | "display" | "source" | "feature"
    )
}

/// What one atom changes, when a context changes it.
#[derive(Debug, Default)]
struct AtomEffect {
    /// The files it reaches: those that gate on it, and those that say a name a gate on it defines or that a derive a `cfg_attr` on it adds gives a method of,
    /// or that are the file of a module a gate on it declares.
    reaches: BTreeSet<FileId>,
    /// Whether it makes every file read: a gate on a glob `use`, or a `cfg_attr` that adds a derive or an attribute that is not known to add nothing that
    /// other code calls.
    everything: bool,
}

/// The gates of the files of the crates, gathered once for a pass and looked up by what a context changes.
///
/// The gates of a file are a function of its text alone, and a pass reads them for every context: a walk of every file, of the names it says and
/// the atoms it gates on, for each of the contexts a package has, though most of what is asked is the same for all of them. The files are read
/// once, into what each atom reaches, and a context's answer is the union of what the atoms it changes reach.
#[derive(Debug, Default)]
pub(super) struct GateIndex {
    /// Whether a file was found that has no gates to read, which makes every file read in every context.
    unknown: bool,
    /// How many files had no gates to read.
    no_gates: u32,
    /// The files whose gates were looked at and that a source root holds: those of the crates' modules, as the planning of contexts reads
    /// them. A file that is not one of them is read: its gates are not asked for here, since a file the planning did not read has none saved to take.
    known: BTreeSet<FileId>,
    /// How many files were listed, whether a source root holds them or not.
    listed: usize,
    /// The files that are read in every context: those that read the cfg some way their gates do not say, and those that say the name of a macro that makes
    /// things under a cfg.
    always: BTreeSet<FileId>,
    /// What each atom changes.
    atoms: BTreeMap<String, AtomEffect>,
    /// The atoms that each file is reached by: what its reading in a context can depend on.
    depends: BTreeMap<FileId, BTreeSet<String>>,
    /// The atoms that make every file read.
    global: BTreeSet<String>,
}

impl GateIndex {
    /// The gates of the files of the modules of `crates`, as the ordinary build lists them.
    #[instrument(level = "debug", skip(db, crates))]
    pub(super) fn of(db: &RootDatabase, crates: &BTreeSet<InputCrate>) -> Self {
        let mut index = Self::default();
        let mut files: BTreeSet<FileId> = BTreeSet::new();
        attach_db(db, || {
            for base in crates {
                let krate = Crate::from(*base);
                // The ordinary build's list of the crate's files, which is saved. A crate with none has its files read: a list made
                // under the context's cfg names files the ordinary build never looked at, whose gates are not saved to take.
                if let Some(listed) = super::super::item_key::files_of(db, krate) {
                    files.extend(listed);
                }
            }
        });
        index.listed = files.len();
        let mut cfg_macros: BTreeSet<String> = BTreeSet::new();
        let mut by_ident: BTreeMap<String, Vec<FileId>> = BTreeMap::new();
        let mut by_stem: BTreeMap<String, Vec<FileId>> = BTreeMap::new();
        let mut without_path: Vec<FileId> = Vec::new();
        // What each atom gates in a file, which is what the atom is, for the files that gate on it.
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut modules: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for file in files {
            // A file that no source root holds is not one the workspace wrote: it has no text of its own to be a gate in.
            if !has_a_source_root(db, file) {
                continue;
            }
            let Some(gates) = gates_of(db, file) else {
                // What is not known of a file is what any of it could say.
                index.unknown = true;
                index.no_gates += 1;
                continue;
            };
            index.known.insert(file);
            cfg_macros.extend(gates.cfg_macros.iter().cloned());
            if gates.opaque {
                index.always.insert(file);
            }
            for ident in &gates.idents {
                by_ident.entry(ident.clone()).or_default().push(file);
            }
            let mut defined = BTreeSet::new();
            let mut module_files = BTreeSet::new();
            for host in &gates.cfg_hosts {
                defined.extend(host.defined.iter().cloned());
                module_files.extend(host.module_file.iter().cloned());
            }
            for atom in &gates.atoms {
                let effect = index.atoms.entry(atom.clone()).or_default();
                effect.reaches.insert(file);
                effect.everything |= gates.binds_unnamed;
                names.entry(atom.clone()).or_default().extend(defined.iter().cloned());
                modules.entry(atom.clone()).or_default().extend(module_files.iter().cloned());
            }
            for effect in &gates.cfg_attr_effects {
                for atom in &effect.atoms {
                    for added in &effect.added {
                        match added {
                            // What a derive adds is methods, and what calls one names it: the names of the methods of the derives that are known.
                            AttrAdded::Derive(traits) => {
                                for name in traits {
                                    match derived_methods(name) {
                                        Some(methods) => names.entry(atom.clone()).or_default().extend(methods.iter().map(|method| (*method).to_owned())),
                                        None => index.atoms.entry(atom.clone()).or_default().everything = true,
                                    }
                                }
                            }
                            AttrAdded::Attribute(name) if !adds_nothing_to_call(name) => index.atoms.entry(atom.clone()).or_default().everything = true,
                            AttrAdded::Attribute(_) => {}
                        }
                    }
                }
            }
            match super::super::item_key::vfs_path_of(db, file).and_then(|path| path.as_path().map(|path| std::path::PathBuf::from(path.as_str()))) {
                Some(path) => {
                    for part in path.components() {
                        let part = std::path::Path::new(part.as_os_str());
                        let stem = part.file_stem().map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
                        let list = by_stem.entry(stem).or_default();
                        if list.last() != Some(&file) {
                            list.push(file);
                        }
                    }
                }
                None => without_path.push(file),
            }
        }
        for name in &cfg_macros {
            index.always.extend(by_ident.get(name).into_iter().flatten().copied());
        }
        for (atom, effect) in &mut index.atoms {
            for name in names.get(atom).into_iter().flatten() {
                effect.reaches.extend(by_ident.get(name).into_iter().flatten().copied());
            }
            if let Some(declared) = modules.get(atom).filter(|declared| !declared.is_empty()) {
                for module in declared {
                    effect.reaches.extend(by_stem.get(module).into_iter().flatten().copied());
                }
                effect.reaches.extend(without_path.iter().copied());
            }
            if effect.everything {
                index.global.insert(atom.clone());
            }
            for file in &effect.reaches {
                index.depends.entry(*file).or_default().insert(atom.clone());
            }
        }
        index
    }

    /// What of `context` a reading of `file` depends on: the atoms it changes that reach the file, and those that make every file read. `None` when the file is read
    /// whatever the context changes, or when nothing is known of it: its reading is of the context as a whole.
    pub(super) fn what_the_file_depends_on(&self, file: FileId, context: &SemanticContextKey) -> Option<SemanticContextKey> {
        if !self.known.contains(&file) || self.always.contains(&file) || self.unknown {
            return None;
        }
        let depends = self.depends.get(&file);
        let of_the_file = |atom: &&String| depends.is_some_and(|atoms| atoms.contains(*atom)) || self.global.contains(*atom);
        Some(SemanticContextKey::new(
            context.enabled().iter().filter(of_the_file).cloned().collect::<Vec<_>>(),
            context.disabled().iter().filter(of_the_file).cloned().collect::<Vec<_>>(),
        ))
    }
}

/// What a context can change, by file.
#[derive(Debug, Default)]
pub(super) struct Relevance {
    /// Every file is read: no way is known to say which are not.
    everything: bool,
    /// The files the context reaches, besides those read in every context.
    reached: BTreeSet<FileId>,
    /// The files that are read in every context.
    always: BTreeSet<FileId>,
    /// The files whose gates were looked at: any other is read.
    known: BTreeSet<FileId>,
    /// How many files hold a gate on an atom the context changes.
    held: usize,
    /// How many files the index lists.
    listed: u64,
}

impl Relevance {
    /// What `context` can change, over the files of the index.
    #[instrument(level = "debug", skip(index))]
    pub(super) fn of(index: &GateIndex, context: &SemanticContextKey) -> Self {
        let mut relevance = Self::default();
        if !SKIP_UNREACHED.load(std::sync::atomic::Ordering::Relaxed) {
            relevance.everything = true;
            return relevance;
        }
        relevance.everything = index.unknown;
        relevance.always = index.always.clone();
        for atom in context.enabled().iter().chain(context.disabled()) {
            if let Some(effect) = index.atoms.get(atom) {
                relevance.reached.extend(effect.reaches.iter().copied());
                relevance.everything |= effect.everything;
            }
        }
        relevance.known = index.known.clone();
        relevance.held = relevance.reached.len();
        relevance.listed = index.listed as u64;
        tracing::info!(
            target: "cordial::semantic::relevance",
            %context,
            everything = u64::from(relevance.everything),
            files_without_gates = u64::from(index.no_gates),
            reached_files = relevance.reached.len() as u64,
            files_read_always = index.always.len() as u64,
            considered_files = index.listed as u64,
            "what a context can change what is read of"
        );
        relevance
    }

    /// How many files are read whatever a context changes, and how many files the index lists.
    pub(super) fn files_read_always(&self) -> u64 {
        self.always.len() as u64
    }

    pub(super) fn files(&self) -> u64 {
        self.listed
    }

    /// How many files the context reaches by an atom it changes.
    pub(super) fn held_files(&self) -> usize {
        self.held
    }

    /// Whether every file is read in the context.
    pub(super) fn reads_everything(&self) -> bool {
        self.everything
    }

    /// Whether what is read of `file` can differ in the context.
    pub(super) fn reaches(&self, file: FileId) -> bool {
        self.everything || !self.known.contains(&file) || self.always.contains(&file) || self.reached.contains(&file)
    }
}
