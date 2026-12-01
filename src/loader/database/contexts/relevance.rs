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

/// The gates of the files of the crates, gathered once for a pass and looked up by what a context changes.
///
/// The gates of a file are a function of its text alone, and a pass reads them for every context: a walk of every file, of the names it says and
/// the atoms it gates on, for each of the contexts a package has, though most of what is asked is the same for all of them. The files are read
/// once, into the lists of the files that say each atom and each name, and a context's answer is the union of the lists of what it changes.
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
    /// The names of the macros that make things under a cfg, of every file.
    cfg_macros: BTreeSet<String>,
    /// The files that read the cfg some way their gates do not say.
    opaque: BTreeSet<FileId>,
    /// The files that name an atom in a gate, by atom.
    by_atom: BTreeMap<String, Vec<FileId>>,
    /// The files that say a name, by name.
    by_ident: BTreeMap<String, Vec<FileId>>,
    /// The `cfg_attr`s of the files, by an atom each names: the file's, and what it adds.
    effects: BTreeMap<String, Vec<Vec<AttrAdded>>>,
    /// What a file's gates define for other code, the names of the modules they declare with a file of their own, and whether one is on a glob `use`.
    defined: BTreeMap<FileId, (BTreeSet<String>, BTreeSet<String>, bool)>,
    /// The files by each stem of a component of their path, and those whose path is not known.
    by_stem: BTreeMap<String, Vec<FileId>>,
    without_path: Vec<FileId>,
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
            index.cfg_macros.extend(gates.cfg_macros.iter().cloned());
            if gates.opaque {
                index.opaque.insert(file);
            }
            for atom in &gates.atoms {
                index.by_atom.entry(atom.clone()).or_default().push(file);
            }
            for ident in &gates.idents {
                index.by_ident.entry(ident.clone()).or_default().push(file);
            }
            for effect in &gates.cfg_attr_effects {
                for atom in &effect.atoms {
                    index.effects.entry(atom.clone()).or_default().push(effect.added.clone());
                }
            }
            if !gates.atoms.is_empty() {
                let mut defined = BTreeSet::new();
                let mut module_files = BTreeSet::new();
                for host in &gates.cfg_hosts {
                    defined.extend(host.defined.iter().cloned());
                    module_files.extend(host.module_file.iter().cloned());
                }
                index.defined.insert(file, (defined, module_files, gates.binds_unnamed));
            }
            match super::super::item_key::vfs_path_of(db, file).and_then(|path| path.as_path().map(|path| std::path::PathBuf::from(path.as_str()))) {
                Some(path) => {
                    for part in path.components() {
                        let part = std::path::Path::new(part.as_os_str());
                        let stem = part.file_stem().map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
                        let list = index.by_stem.entry(stem).or_default();
                        if list.last() != Some(&file) {
                            list.push(file);
                        }
                    }
                }
                None => index.without_path.push(file),
            }
        }
        index
    }
}

/// What a context can change, by file.
#[derive(Debug, Default)]
pub(super) struct Relevance {
    /// Every file is read: no way is known to say which are not.
    everything: bool,
    /// The files that hold a gate on an atom the context changes, or read the cfg some way their gates do not say.
    held: BTreeSet<FileId>,
    /// The files the context reaches by what they say or by the module they are the file of, besides those it holds.
    reached: BTreeSet<FileId>,
    /// The files whose gates were looked at: any other is read.
    known: BTreeSet<FileId>,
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
        let atoms: BTreeSet<String> = context.enabled().iter().chain(context.disabled()).cloned().collect();
        let mut names: BTreeSet<String> = index.cfg_macros.clone();
        let mut module_files: BTreeSet<String> = BTreeSet::new();
        let (mut unknown_derives, mut unknown_attributes) = (0u32, 0u32);
        relevance.held.extend(index.opaque.iter().copied());
        let mut glob_gate = false;
        for atom in &atoms {
            for file in index.by_atom.get(atom).into_iter().flatten() {
                relevance.held.insert(*file);
                if let Some((defined, modules, glob)) = index.defined.get(file) {
                    names.extend(defined.iter().cloned());
                    module_files.extend(modules.iter().cloned());
                    glob_gate |= *glob;
                }
            }
            for added in index.effects.get(atom).into_iter().flatten().flatten() {
                match added {
                    // What a derive adds is methods, and what calls one names it: the names of the methods of the derives that are known.
                    AttrAdded::Derive(traits) => {
                        for name in traits {
                            match derived_methods(name) {
                                Some(methods) => names.extend(methods.iter().map(|method| (*method).to_owned())),
                                None => unknown_derives += 1,
                            }
                        }
                    }
                    AttrAdded::Attribute(name) if !adds_nothing_to_call(name) => unknown_attributes += 1,
                    AttrAdded::Attribute(_) => {}
                }
            }
        }
        // What a gate gives other code is the names it defines: a glob brings in names it does not say.
        relevance.everything |= glob_gate || unknown_derives > 0 || unknown_attributes > 0;
        for name in &names {
            relevance.reached.extend(index.by_ident.get(name).into_iter().flatten().copied());
        }
        if !module_files.is_empty() {
            for module in &module_files {
                relevance.reached.extend(index.by_stem.get(module).into_iter().flatten().copied());
            }
            relevance.reached.extend(index.without_path.iter().copied());
        }
        relevance.known = index.known.clone();
        tracing::info!(
            target: "cordial::semantic::relevance",
            %context,
            everything = u64::from(relevance.everything),
            unknown_derives = u64::from(unknown_derives),
            unknown_attributes = u64::from(unknown_attributes),
            glob_gates = u64::from(glob_gate),
            files_without_gates = u64::from(index.no_gates),
            held_files = relevance.held.len() as u64,
            reached_files = relevance.reached.len() as u64,
            considered_files = index.listed as u64,
            names = names.len() as u64,
            "what a context can change what is read of"
        );
        relevance
    }

    /// How many files hold a gate on an atom the context changes, or read the cfg some way their gates do not say.
    pub(super) fn held_files(&self) -> usize {
        self.held.len()
    }

    /// Whether every file is read in the context.
    pub(super) fn reads_everything(&self) -> bool {
        self.everything
    }

    /// Whether what is read of `file` can differ in the context.
    pub(super) fn reaches(&self, file: FileId) -> bool {
        self.everything || self.held.contains(&file) || !self.known.contains(&file) || self.reached.contains(&file)
    }
}
