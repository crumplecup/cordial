//! The definition map and the impl indexes of a crate, depended on as their fingerprints.
//!
//! Every function reads the definition map of its crate to resolve a name, and the map is made
//! from the text of every file of the crate, so a memo that read it depends on all of them: an edit
//! to one function's body makes the evidence of every function of the crate stale, though the map
//! the edit makes is the one it had. The fingerprint is a persisted query of the map's value, and
//! what read the map is saved as depending on it (`Database::register_cutoff`): after an edit it
//! runs again, finds the map as it was, and does not change, and what read it is still valid.
//!
//! The fingerprint is `ra_ap_hir_def::nameres::stable`: a hash of everything in the map, with each
//! id replaced by what it stands for, written so that a field rust-analyzer adds to the map is a
//! compile error there until it is accounted for. What it could not give a meaning that survives
//! the process it makes volatile, which is safe (it differs in every process, so nothing is reused)
//! and counted.
//!
//! The impl indexes (what method resolution searches for the impls of a type, and for the impls of
//! a trait) are the same: made from every impl of the crate, read by every function that calls a
//! method, and the same after an edit to a body. They have a fingerprint each
//! (`ra_ap_hir_ty::method_resolution::stable`).

use ra_ap_hir::attach_db;
use ra_ap_ide_db::base_db::Crate as InputCrate;
use tracing::instrument;

use super::SourceDatabase;
use super::queries::SemanticDatabase;

/// The hash of a fingerprint, saying (for a person looking into why nothing was reused) what in
/// it had no meaning that survives the process.
fn hash_of(what: &'static str, fingerprint: ra_ap_hir_expand::stable::StableFingerprint) -> u64 {
    // One event for every fingerprint, volatile or not, so that how many were made and how many
    // could not be given a meaning that survives the process are both counted.
    tracing::debug!(
        target: "cordial::cache",
        what,
        volatile = fingerprint.volatile,
        reasons = ?fingerprint.reasons,
        "a fingerprint made: what is volatile in it has no meaning that survives the process, and \
         what read it is not reused across an edit"
    );
    fingerprint.hash
}

/// A hash of the definition map of `krate`.
#[salsa::tracked(persist, returns(copy))]
#[instrument(level = "debug", skip(db))]
#[hotpath::measure]
pub(super) fn def_map_fingerprint(db: &dyn SemanticDatabase, krate: InputCrate) -> u64 {
    let root = db.root_database();
    attach_db(root, || {
        hash_of(
            "a definition map",
            ra_ap_hir_def::nameres::stable::def_map_fingerprint(root, krate),
        )
    })
}

/// A hash of which definitions of `krate` a macro generated, by description: what `generated_in`
/// says is there, without the definitions themselves.
///
/// What reads the index (`resolve`, for a derive's methods and what an attribute macro wrapped) asks
/// it for the definition with a description, and a definition is its description: the same
/// descriptions are the same definitions. The index is made by reading every definition of the
/// crate, so what read it depends on every file, though an edit to a body leaves the index as it was.
#[salsa::tracked(persist, returns(copy))]
#[instrument(level = "debug", skip(db))]
#[hotpath::measure]
pub(super) fn generated_in_fingerprint(db: &dyn SemanticDatabase, krate: InputCrate) -> u64 {
    use std::hash::{Hash, Hasher};
    let root = db.root_database();
    // What each file of the crate generated, one persisted answer for each: an edit to a file makes its answer run again and no other, and the
    // fingerprint, which is made of them, is the same when the descriptions are.
    let mut files = crate::loader::database::ra_queries::module_files_of(root, krate);
    files.sort();
    files.dedup();
    let mut descriptions: Vec<String> = files
        .iter()
        .flat_map(|file| {
            super::item_key::generated_in_file(
                db,
                crate::loader::database::ra_queries::FileCrateKey::new(db, *file, krate),
            )
            .keys()
            .map(|description| description.text())
        })
        .collect();
    descriptions.sort();
    if tracing::enabled!(target: "cordial::semantic::generated_check", tracing::Level::DEBUG) {
        // The index of the whole crate is what a description is looked up in when its file does not have it: a definition it has that no file's
        // index has is one the fingerprint does not say, and what read it would not run again when it changed.
        let whole = super::item_key::generated_in(db, krate);
        let said: std::collections::HashSet<&str> = descriptions.iter().map(String::as_str).collect();
        let missing: Vec<String> = whole
            .keys()
            .map(|description| description.text())
            .filter(|description| !said.contains(description.as_str()))
            .collect();
        let unsaid = missing.len();
        tracing::debug!(
            target: "cordial::semantic::generated_check",
            files = files.len(),
            said = said.len(),
            whole = whole.len(),
            unsaid,
            examples = ?missing.iter().take(4).collect::<Vec<_>>(),
            "the descriptions the files of a crate generated, beside those the whole crate did"
        );
    }
    // Hash the existing text encoding, rather than the internal enum's derived
    // Hash, to preserve the fingerprint when only the representation changes.
    // A hasher with no key of its own keeps the same result in every process.
    let mut hasher = std::hash::DefaultHasher::new();
    descriptions.len().hash(&mut hasher);
    for description in descriptions {
        description.hash(&mut hasher);
    }
    hasher.finish()
}

/// A hash of the inherent impls of `krate`.
#[salsa::tracked(persist, returns(copy))]
#[instrument(level = "debug", skip(db))]
#[hotpath::measure]
pub(super) fn inherent_impls_fingerprint(db: &dyn SemanticDatabase, krate: InputCrate) -> u64 {
    let root = db.root_database();
    attach_db(root, || {
        hash_of(
            "the inherent impls of a crate",
            ra_ap_hir_ty::method_resolution::stable::inherent_impls_fingerprint(root, krate),
        )
    })
}

/// A hash of the trait impls of `krate`.
#[salsa::tracked(persist, returns(copy))]
#[instrument(level = "debug", skip(db))]
#[hotpath::measure]
pub(super) fn trait_impls_fingerprint(db: &dyn SemanticDatabase, krate: InputCrate) -> u64 {
    let root = db.root_database();
    attach_db(root, || {
        hash_of(
            "the trait impls of a crate",
            ra_ap_hir_ty::method_resolution::stable::trait_impls_fingerprint(root, krate),
        )
    })
}

impl SourceDatabase {
    /// Whether what is saved depends on the definition map's fingerprint.
    pub(super) fn reuses_across_edits(&self) -> bool {
        self.cargo_options
            .as_ref()
            .is_some_and(|options| *options.reuse_across_edits())
    }

    /// Say that the fingerprint stands for the definition map, so that a save depends on it.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn declare_cutoffs(&self) {
        if !self.reuses_across_edits() {
            return;
        }
        for (query, fingerprint) in [
            ("crate_local_def_map", "def_map_fingerprint"),
            ("inherent_impls_for_crate", "inherent_impls_fingerprint"),
            ("trait_impls_for_crate", "trait_impls_fingerprint"),
            ("generated_in", "generated_in_fingerprint"),
        ] {
            let declared = <dyn salsa::Database>::register_cutoff(&self.db, query, fingerprint);
            tracing::debug!(target: "cordial::cache", query, fingerprint, declared, "a fingerprint declared");
        }
    }

    /// Ask for the fingerprint of every local crate's definition map, as a save needs to find them.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn ask_fingerprints(&self) {
        if !self.reuses_across_edits() {
            return;
        }
        attach_db(&self.db, || {
            for krate in ra_ap_hir::Crate::all(&self.db) {
                if krate.origin(&self.db).is_local() {
                    self.ask_crate_fingerprints(krate.base());
                }
            }
        });
    }

    /// Prepare one crate's persistence cutoffs while its semantic indexes are available.
    pub(super) fn ask_crate_fingerprints(&self, krate: InputCrate) {
        let _ = def_map_fingerprint(&self.db, krate);
        let _ = inherent_impls_fingerprint(&self.db, krate);
        let _ = trait_impls_fingerprint(&self.db, krate);
        let _ = generated_in_fingerprint(&self.db, krate);
    }

    /// Ask for one fingerprint, so that a restored database has the query set up before a memo
    /// that depends on it is verified.
    pub(super) fn warm_fingerprint(&self) {
        if !self.reuses_across_edits() {
            return;
        }
        attach_db(&self.db, || {
            if let Some(krate) = ra_ap_hir::Crate::all(&self.db)
                .into_iter()
                .find(|krate| krate.origin(&self.db).is_local())
            {
                self.ask_crate_fingerprints(krate.base());
            }
        });
    }
}
