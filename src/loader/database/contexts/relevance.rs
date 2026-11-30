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
use std::collections::BTreeSet;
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

/// What a context can change, by file.
#[derive(Debug, Default)]
pub(super) struct Relevance {
    /// Every file is read: no way is known to say which are not.
    everything: bool,
    /// The files that hold a gate on an atom the context changes, or read the cfg some way their gates do not say.
    held: BTreeSet<FileId>,
    /// The names a changed gate defines or shows, and the macros that make things under a cfg.
    names: BTreeSet<String>,
    /// The names of the modules that a gate on an atom the context changes declares with a file of their own (`#[cfg(unix)] mod platform;`): the file is
    /// not gated by anything it says, and is as much in or out of the context as the module is.
    module_files: BTreeSet<String>,
    /// How many derives and attribute macros a `cfg_attr` on an atom of the context adds that are not known to add nothing that other code
    /// calls: each makes every file read.
    unknown_derives: u32,
    unknown_attributes: u32,
    /// Whether a gate on an atom of the context is on a glob `use`.
    glob_gate: bool,
    /// How many files had no gates to read.
    no_gates: u32,
    /// The files whose gates were looked at: those of the crates' modules, as the planning of contexts reads them. A file that is not
    /// one of them is read: its gates are not asked for here, since a file the planning did not read has none saved to take.
    considered: BTreeSet<FileId>,
}

impl Relevance {
    /// What `context` can change, over the files of the modules of `crates`.
    #[instrument(level = "debug", skip(db, crates))]
    pub(super) fn of(
        db: &RootDatabase,
        context: &SemanticContextKey,
        crates: &BTreeSet<InputCrate>,
    ) -> Self {
        let mut relevance = Self::default();
        if !SKIP_UNREACHED.load(std::sync::atomic::Ordering::Relaxed) {
            relevance.everything = true;
            return relevance;
        }
        let atoms: BTreeSet<String> = context.enabled().iter().chain(context.disabled()).cloned().collect();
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
        relevance.considered = files.clone();
        let considered = files.len();
        for file in files {
            // A file that no source root holds is not one the workspace wrote: it has no text of its own to be a gate in.
            if !has_a_source_root(db, file) {
                continue;
            }
            let Some(gates) = gates_of(db, file) else {
                // What is not known of a file is what any of it could say.
                relevance.everything = true;
                relevance.no_gates += 1;
                continue;
            };
            relevance.names.extend(gates.cfg_macros.iter().cloned());
            if gates.opaque || !gates.atoms.is_disjoint(&atoms) {
                relevance.held.insert(file);
            }
            for effect in gates.cfg_attr_effects.iter().filter(|effect| !effect.atoms.is_disjoint(&atoms)) {
                for added in &effect.added {
                    match added {
                        // What a derive adds is methods, and what calls one names it: the names of the methods of the derives that are known.
                        AttrAdded::Derive(traits) => {
                            for name in traits {
                                match derived_methods(name) {
                                    Some(methods) => relevance.names.extend(methods.iter().map(|method| (*method).to_owned())),
                                    None => relevance.unknown_derives += 1,
                                }
                            }
                        }
                        AttrAdded::Attribute(name) if !adds_nothing_to_call(name) => relevance.unknown_attributes += 1,
                        AttrAdded::Attribute(_) => {}
                    }
                }
            }
            if !gates.atoms.is_disjoint(&atoms) {
                // What a gate gives other code is the names it defines: the items, fields, variants and methods inside it, what an `impl`
                // is for and a `use` binds. Not what it writes: a gated function that returns `u8` does not make every file that says `u8` a
                // file it reaches. A glob brings in names it does not say.
                relevance.glob_gate |= gates.binds_unnamed;
                relevance.everything |= gates.binds_unnamed;
                for host in &gates.cfg_hosts {
                    relevance.names.extend(host.defined.iter().cloned());
                    relevance.module_files.extend(host.module_file.iter().cloned());
                }
            }
        }
        relevance.everything |= relevance.unknown_derives > 0 || relevance.unknown_attributes > 0;
        tracing::info!(
            target: "cordial::semantic::relevance",
            %context,
            everything = u64::from(relevance.everything),
            unknown_derives = u64::from(relevance.unknown_derives),
            unknown_attributes = u64::from(relevance.unknown_attributes),
            glob_gates = u64::from(relevance.glob_gate),
            files_without_gates = u64::from(relevance.no_gates),
            held_files = relevance.held.len() as u64,
            considered_files = considered as u64,
            names = relevance.names.len() as u64,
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
    #[instrument(level = "trace", skip(self, db))]
    pub(super) fn reaches(&self, db: &RootDatabase, file: FileId) -> bool {
        if self.everything || self.held.contains(&file) || !self.considered.contains(&file) || !has_a_source_root(db, file) {
            return true;
        }
        if !self.module_files.is_empty()
            && super::super::item_key::vfs_path_of(db, file)
                .and_then(|path| path.as_path().map(|path| std::path::PathBuf::from(path.as_str())))
                .is_none_or(|path| {
                    path.components().any(|part| {
                        let part = std::path::Path::new(part.as_os_str());
                        self.module_files.contains(&part.file_stem().map_or_else(String::new, |stem| stem.to_string_lossy().into_owned()))
                    })
                })
        {
            return true;
        }
        gates_of(db, file).is_none_or(|gates| !gates.idents.is_disjoint(&self.names))
    }
}
