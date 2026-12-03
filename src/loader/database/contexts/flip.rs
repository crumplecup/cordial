//! A cfg context as the ordinary crates under changed cfg, flipped in place.
//!
//! A context used to be copies of the crates under their own files (`context_crates`), so that what the ordinary
//! build computed stayed valid beside it. Rust-analyzer now asks the cfg one atom at a time and a finished
//! definition map is read by module (`docs/planning/contexts-as-flips.md`), so a crate's own cfg can change and
//! only what read a flipped atom runs again. A context writes its change, is read from the same crates and files,
//! and the ordinary cfg is written back.

use super::LocalCfgs;
use crate::SemanticContextKey;
use crate::loader::database::SourceDatabase;
use crate::loader::database::context_crates::ContextCrates;
use ra_ap_cfg::CfgOptions;
use ra_ap_ide_db::base_db::Crate as InputCrate;
use ra_ap_hir::attach_db;
use ra_ap_hir_def::nameres::crate_declared_query_keys;
use ra_ap_hir_def::nameres::stable::module_fingerprints;
use salsa::Durability;
use salsa::Setter as _;
use std::collections::HashMap;
use tracing::instrument;

/// What the local crates were in the ordinary build: the items each declared, and (when the run records what a
/// definition map cost) what each module said, so that a context can be told from it.
pub(super) struct Ordinary {
    /// Every function the local crates declare.
    declared: HashMap<InputCrate, std::collections::HashSet<salsa::Id>>,
    modules: Option<HashMap<InputCrate, HashMap<u64, u64>>>,
}

/// A pass over the contexts that flips the ordinary crates: what they were, what only the contexts so far have,
/// and the revision it began at. The cfg is written from one context straight to the next, so what a context
/// computed stays for the one after it; the ordinary cfg is written back, and what the flips changed is forgotten,
/// once, when the pass is done.
pub(super) struct FlipRun {
    ordinary: Ordinary,
    start: salsa::Revision,
}

impl FlipRun {
    /// What each module of each local crate said in the ordinary build, when that was recorded.
    pub(super) fn modules(&self) -> Option<&HashMap<InputCrate, HashMap<u64, u64>>> {
        self.ordinary.modules()
    }
}

impl Ordinary {
    /// What each module of each local crate said, when that was recorded.
    pub(super) fn modules(&self) -> Option<&HashMap<InputCrate, HashMap<u64, u64>>> {
        self.modules.as_ref()
    }
}

/// A flipped session: the crates it is over, with their ordinary cfgs, and what the flips have changed so far. The
/// contexts pass and the leaf pass are two parts of one session when the run can be, so that the ordinary cfg is put
/// back, what the flips changed forgotten and the maps settled once, when the last of them is done, and the second
/// part begins from the flipped state the first leaves.
pub(in crate::loader::database) struct FlipSession {
    pub(super) cfgs: LocalCfgs,
    pub(super) run: Option<FlipRun>,
}

/// When the memos that could not have been reached are shown valid without running a query (see `certify_unchanged`): `RESTORED` (the
/// default) in the pass after a restore and in no pass of a flip, `ALWAYS` in every pass, or `NEVER`. The passes of a flip cost 31 s of
/// cordial's own cold run and 19.6 s of its incremental one, and the verification they spared (3 million memos in the leaves) did not
/// shorten the time of the leaves at all: a memo verified costs less than a memo examined to be certified, and what a flip costs is the
/// queries it makes run again, not the memos it finds valid.
static CERTIFY_FLIPS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(RESTORED);
const RESTORED: u8 = 0;
const ALWAYS: u8 = 1;
const NEVER: u8 = 2;

/// Make the certification of flips happen in every run (`true`) or in none (`false`), instead of in a run that restored a state. A test of
/// what it changes runs a project both ways, and a measurement of what it saves does.
pub fn certify_flips(on: bool) {
    CERTIFY_FLIPS.store(if on { ALWAYS } else { NEVER }, std::sync::atomic::Ordering::Relaxed);
}

impl SourceDatabase {
    /// Begin a flipped session over the crates the files in `paths` reach (and every crate cfg contexts are about, when
    /// contexts are copied and not flipped).
    #[instrument(level = "debug", skip(self, paths))]
    pub(in crate::loader::database) fn begin_session(&mut self, paths: &[std::path::PathBuf]) -> FlipSession {
        let reach = self.crates_reaching(paths);
        let cfgs = LocalCfgs::capture(&self.db, &reach);
        let run = self.begin_flips(&cfgs);
        FlipSession { cfgs, run }
    }

    /// End a session: the ordinary cfg is back, what the flips changed forgotten, and the maps settled.
    #[instrument(level = "debug", skip(self, session))]
    pub(in crate::loader::database) fn finish_session(&mut self, session: FlipSession) {
        if let Some(run) = session.run {
            self.finish_flips(&session.cfgs, run);
        }
    }

    /// Give each local crate the cfg `context` makes of its ordinary one, and say which crates they are.
    #[instrument(level = "debug", skip(self, cfgs))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn flip_context(
        &mut self,
        cfgs: &LocalCfgs,
        context: &SemanticContextKey,
    ) -> ContextCrates {
        // The maps an earlier process made of this flip are what its crates make their maps from: the modules nothing has changed are taken as they were, and the macro calls
        // that only the flip declares are not expanded again.
        {
            let (installed, offered) = ra_ap_hir_def::nameres::install_flipped_maps(&self.db, &context.to_string());
            tracing::info!(target: "cordial::eviction", %context, installed = installed as u64, offered = offered as u64, "the maps an earlier process made of this flip");
        }
        // What the flips replace is kept as it was, so that the ordinary state is put back and not made again: from the first write on. What is computed before it,
        // with the ordinary cfg, is the ordinary state's and stays.
        salsa::Database::record_memo_layer(&mut self.db);
        let _write = crate::Segment::begin("flip_write");
        let pairs = cfgs.pairs(context);
        let mut flipped = 0usize;
        let mut crates = Vec::new();
        for ((krate, _), (_, changed)) in cfgs.cfgs().zip(pairs) {
            flipped += usize::from(self.write_cfg(*krate, changed));
            crates.push(*krate);
        }
        tracing::info!(
            target: "cordial::semantic::contexts",
            %context,
            crates = crates.len() as u64,
            flipped = flipped as u64,
            "a context's cfg is written into the ordinary crates"
        );
        drop(_write);
        // First the definition maps of the crates written, which what is read of a flip is read through and which the pass reads by (the
        // harvest would make them as its first reads do): the memos that read a map are shown unchanged only once it is known whether the
        // map changed.
        {
            let _maps = crate::Segment::begin("maps");
            ra_ap_hir::attach_db(&self.db, || {
                for krate in &crates {
                    let _ = ra_ap_hir_def::nameres::crate_def_map(&self.db, *krate);
                }
            });
        }
        self.certify_unchanged("flip", &format!("{context}"));
        ContextCrates::in_place(context.clone(), crates)
    }

    /// Make the local crates' definition maps again under the ordinary cfg, and the maps of the blocks that
    /// remain, on this thread. A map made again deletes the modules the flip added and makes the others again, and
    /// the threads that verify what is saved would otherwise do it among themselves, one deleting or updating a
    /// module that another is reading: a tracked struct must be made again in a revision before it is read in it.
    #[instrument(level = "debug", skip(self, cfgs))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn settle_ordinary(&mut self, cfgs: &LocalCfgs) {
        use ra_ap_hir_def::BlockId;
        use ra_ap_hir_def::declaration::settle_block_map;
        use salsa::plumbing::FromId as _;
        let _settle = crate::Segment::begin("settle");
        let started = std::time::Instant::now();
        tracing::info!(
            target: "cordial::def_map",
            "the definition maps and the bodies of the local crates are about to be made again under the ordinary cfg"
        );
        let blocks = {
            let _keys = crate::Segment::begin("block_keys");
            salsa::Database::memo_keys(&mut self.db, &["block_def_map"])
        };
        let revision = self.revision();
        let db = &self.db;
        let mut remade = 0u64;
        // The blocks that are held now, by id and not by what they are of: a block that a body made again without is
        // deleted, and one that was read in the revision cannot be deleted in it, so nothing reads a block here until the
        // bodies are made again.
        let held = blocks.clone();
        attach_db(db, || {
            {
                let _maps = crate::Segment::begin("maps");
                for (krate, _) in cfgs.cfgs() {
                    let _ = ra_ap_hir_def::nameres::crate_def_map(db, *krate);
                }
            }
            // The bodies are not made again here. They were, all of them, so that none would be made later in parallel
            // and delete a block that another thread had read in the revision; but a body that was never made in this
            // process was made here for nothing (13,467 bodies and the 44,566 expansions in them on amenable, 4 s and
            // more), and a tracked struct that was read in a revision is now deleted in a later one and not refused. A
            // body that a flip made is made again when something asks for it, against the ordinary cfg.
            let gone = held
                .iter()
                .filter(|key| salsa::Database::existence(db, **key) != salsa::Existence::Exists)
                .count();
            tracing::info!(
                target: "cordial::def_map",
                revision = ?revision,
                blocks_held = held.len() as u64,
                blocks_gone_after_bodies = gone as u64,
                "the blocks the bodies made again no longer make: deleted before the blocks are read"
            );
            let _blocks = crate::Segment::begin("blocks");
            for key in blocks {
                settle_block_map(db, BlockId::from_id(key));
                remade += 1;
            }
        });
        tracing::info!(
            target: "cordial::def_map",
            crates = cfgs.cfgs().count() as u64,
            blocks = remade,
            micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            "the definition maps of the local crates and of the blocks that remain are made again under the ordinary cfg"
        );
    }

    /// Put each local crate's ordinary cfg back.
    #[instrument(level = "debug", skip(self, cfgs))]
    #[hotpath::measure(impl_type = "SourceDatabase")]
    pub(super) fn restore_cfgs(&mut self, cfgs: &LocalCfgs) {
        let _restore = crate::Segment::begin("restore");
        for (krate, ordinary) in cfgs.cfgs() {
            self.write_cfg(*krate, ordinary.clone());
        }
    }

    /// The local crates as they are now, which is the ordinary build.
    #[instrument(level = "debug", skip(self, cfgs))]
    pub(super) fn ordinary_state(&mut self, cfgs: &LocalCfgs) -> Ordinary {
        let declared = cfgs
            .cfgs()
            .map(|(krate, _)| {
                let keys = crate_declared_query_keys(&mut self.db, *krate);
                (*krate, keys.into_iter().collect())
            })
            .collect();
        // The audit of each flip hashes every module of every crate, which is a walk of the package for each context: it is asked for by a log that
        // says it is wanted (debug), and not by the one every run has.
        let modules = tracing::enabled!(target: "cordial::def_map", tracing::Level::DEBUG).then(|| {
            cfgs.cfgs()
                .map(|(krate, _)| (*krate, self.module_hashes(*krate)))
                .collect()
        });
        Ordinary { declared, modules }
    }

    /// What the flipped crates declare that the ordinary build does not: the expansions of a macro call only the flip declares, and the impls and items they make. It is kept in the
    /// saved state and not forgotten: its ids are never deleted, its queries that are saved are guarded against a module the map does not have, what the tool saved of it is
    /// saved with it, and what the next run's flip in would make again is then verified and not made. It is counted here, for the save after the flips to say whether it pays.
    #[instrument(level = "debug", skip(self, ordinary))]
    pub(super) fn say_what_only_the_flip_declares(&mut self, ordinary: &Ordinary, context: &SemanticContextKey) {
        let _declared = crate::Segment::begin("declared_keys");
        let (mut now, mut before_total, mut kept) = (0u64, 0u64, 0u64);
        for (krate, before) in &ordinary.declared {
            let declared = crate_declared_query_keys(&mut self.db, *krate);
            now += declared.len() as u64;
            before_total += before.len() as u64;
            kept += declared.iter().filter(|key| !before.contains(*key)).count() as u64;
        }
        let was = self.kept_by_context.insert(context.to_string(), kept).unwrap_or(0);
        self.kept_from_the_flips += kept.saturating_sub(was);
        tracing::info!(
            target: "cordial::eviction",
            declared_flipped = now,
            declared_ordinary = before_total,
            declared_only_flipped_and_kept = kept,
            "what the flipped crates declare that the ordinary build does not"
        );
    }

    /// A pass over the contexts begins: the local crates as they are are the ordinary build, when the contexts are
    /// flipped.
    pub(super) fn begin_flips(&mut self, cfgs: &LocalCfgs) -> Option<FlipRun> {
        let _begin = crate::Segment::begin("begin_flips");
        self.say_the_crates("ordinary", None);
        // What the flips replace is kept as it was, so that the ordinary state is put back and not made again.
        // And the fields of the cells the flips write: they are put back as they were, with when each was written, and not written back by running what made them.
        ra_ap_hir_def::nameres::keep_cells_over_layers(&mut self.db);
        // And what the keys of the maps hold is said, so that what a flip computed by reading them is kept by it.
        ra_ap_hir_def::nameres::key_kinds::describe(&mut self.db);
        ra_ap_hir_ty::method_resolution::keep_impl_cells_over_layers(&mut self.db);
        // And the modules each crate has now are the ordinary build's, which the maps the flips make are kept against.
        let crates: Vec<InputCrate> = cfgs.cfgs().map(|(krate, _)| *krate).collect();
        ra_ap_hir_def::nameres::begin_flip_pass(&self.db, &crates);
        Some(FlipRun {
            start: self.revision(),
            ordinary: self.ordinary_state(cfgs),
        })
    }

    /// A context is finished. For a flip, what only it has is told before eviction takes the values its members
    /// are read from, and kept for the end of the pass: the cfg stays as it is, and the next context is written
    /// over it.
    #[instrument(level = "debug", skip(self, cfgs, run))]
    pub(super) fn end_context(
        &mut self,
        after: &str,
        context: &SemanticContextKey,
        cfgs: &LocalCfgs,
        run: Option<&mut FlipRun>,
    ) {
        let flipped = run.is_some();
        if flipped {
            // The maps this flip made are kept, as the flip's, while they are the last the crates made.
            let crates: Vec<InputCrate> = cfgs.cfgs().map(|(krate, _)| *krate).collect();
            let kept = ra_ap_hir_def::nameres::capture_flipped_maps(&self.db, &context.to_string(), &crates);
            tracing::info!(target: "cordial::eviction", %context, maps_kept = kept as u64, "the maps a flip made are kept for the next process");
        }
        if let Some(run) = run {
            self.say_what_only_the_flip_declares(&run.ordinary, context);
        }
        {
            let _finish = crate::Segment::begin("finish_context");
            self.finish_context(after);
        }
        if flipped {
            // What the flip computed is kept by what it read while its cfgs are in force, and given back to a later flip, or a later run, that reads the same. Last:
            // what ending the context computes is the flip's too.
            ra_ap_hir::attach_db(&self.db, || <dyn salsa::Database>::keep_variants(&self.db));
        }
        self.report_slots(after);
    }

    /// Say how many module ids, block ids and cells exist, so that what grows with the contexts is named: module and
    /// block ids are never deleted, and the cells are.
    #[instrument(level = "debug", skip(self))]
    pub(super) fn report_slots(&self, when: &str) {
        let _slots = crate::Segment::begin("report_slots");
        let slots = <dyn salsa::Database>::struct_slots(
            &self.db,
            &["ModuleIdLt", "BlockIdLt", "ModuleCellLt", "DiagnosticsCellLt"],
        );
        let count = |name: &str| {
            slots.iter().find(|(found, _)| *found == name).map_or(0, |(_, count)| *count)
        };
        tracing::info!(
            target: "cordial::slots",
            when,
            module_ids = count("ModuleIdLt"),
            block_ids = count("BlockIdLt"),
            module_cells = count("ModuleCellLt"),
            diagnostics_cells = count("DiagnosticsCellLt"),
            "what the module and block ids and the cells hold"
        );
    }

    /// What the writes cannot have reached is shown valid, without running a query, so that verification walks only what they could have:
    /// a flip wrote the cfg of every crate, and verification walked every memo that read any of it, to find that nearly none changed.
    pub(in crate::loader::database) fn certify_unchanged(&mut self, step: &'static str, context: &str) {
        let wanted = match CERTIFY_FLIPS.load(std::sync::atomic::Ordering::Relaxed) {
            ALWAYS => true,
            NEVER => false,
            _ => step == "restore" && self.restored,
        };
        if !wanted {
            return;
        }
        let _certify = crate::Segment::begin("certify");
        let certified = salsa::Database::certify_unchanged_memos(&mut self.db);
        // Said by the step, so that the pass after a flip, the pass when the ordinary cfg is back and the pass after a restore are each their own
        // numbers, and what each left by the query and what kept it.
        tracing::info!(
            target: "cordial::semantic::contexts",
            step,
            %context,
            certified_memos = certified.certified,
            certify_left_memos = certified.left,
            certify_edges = certified.edges,
            certify_valid_by_durability = certified.valid_by_durability,
            certify_micros = certified.micros,
            "the memos a flip could not have reached were shown valid without running a query"
        );
        for (query, memos) in &certified.certified_for {
            tracing::info!(
                target: "cordial::certify_certified",
                label = %format!("{step} {query}"),
                memos = *memos,
                "memos of a query a pass showed valid and marked"
            );
        }
        for (left, memos) in &certified.left_for {
            tracing::info!(
                target: "cordial::certify_left",
                label = %format!("{step} {left}"),
                memos = *memos,
                "memos of a query a pass could not show valid, and what kept them"
            );
        }
    }

    /// The contexts are all done: the ordinary cfg is written back, what the flips changed and what only they had
    /// is forgotten, and the maps are made again for what is verified next.
    #[instrument(level = "debug", skip(self, cfgs, run))]
    pub(super) fn finish_flips(&mut self, cfgs: &LocalCfgs, run: FlipRun) {
        let _finish = crate::Segment::begin("finish_flips");
        self.restore_cfgs(cfgs);
        self.swap_back_the_ordinary_state(run.start);
        ra_ap_hir_def::nameres::end_flip_pass(&self.db);
        self.settle_flipped_crates(cfgs);
        self.certify_unchanged("ordinary_back", "");
        self.say_the_crates("restored", None);
        self.report_slots("flips finished");
    }

    /// The flipped contexts are all done: the maps first, so that the modules the flips added are deleted and a
    /// block's module that is gone can be told; what is not declared is forgotten, which starts a revision; and
    /// the maps again in it, so that what is verified next reads only what has been made in the revision it is
    /// read in.
    pub(super) fn settle_flipped_crates(&mut self, cfgs: &LocalCfgs) {
        let _settle = crate::Segment::begin("settle_flipped");
        self.settle_ordinary(cfgs);
        self.forget_undeclared_roots();
        self.settle_ordinary(cfgs);
    }

    /// The database's revision now, which a context's flips are measured from.
    pub(super) fn revision(&self) -> salsa::Revision {
        salsa::plumbing::current_revision(&self.db)
    }

    /// Put back what the flips replaced, as it was: the ordinary state's memos go in their slots with their own headers, and what the flips had there (and what they made
    /// that read what they changed) is kept as a layer. The atoms' queries run again and find the values they had, and what read them stays valid as it was.
    #[instrument(level = "debug", skip(self))]
    pub(super) fn swap_back_the_ordinary_state(&mut self, revision: salsa::Revision) {
        let _swap = crate::Segment::begin("swap_back");
        let started = std::time::Instant::now();
        let before = self.revision();
        let layer = salsa::Database::end_memo_layer(&mut self.db);
        let held = layer.len();
        *self.flip_layer.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(layer);
        tracing::info!(
            target: "cordial::eviction",
            held,
            since = ?revision,
            revision_before = ?before,
            revision_after = ?self.revision(),
            micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            "what the flips replaced is put back, and what they held is kept as a layer"
        );
    }

    /// Ask, of every impl, trait, enum and block the database holds, whether the definition map declares it, and forget
    /// nothing. What the ordinary build says of itself before the flips is the same after them, and asked before the save it
    /// is in the saved state: asked after, a restored run asks it again for every one (13,000 queries on amenable).
    #[instrument(level = "debug", skip(self))]
    pub(in crate::loader::database) fn prime_declared_roots(&mut self) {
        use ra_ap_hir_def::declaration::{
            block_declaration, enum_declaration, impl_declaration, trait_declaration,
        };
        use ra_ap_hir_def::{BlockId, EnumId, ImplId, TraitId};
        use salsa::plumbing::FromId as _;
        let _prime = crate::Segment::begin("declared_roots");
        // What each crate of the workspace's map was made from, so that the state that is saved holds it and a run that takes it up can take from the map what an edit did not change.
        let crates = ra_ap_ide_db::base_db::all_crates(&self.db);
        tracing::info!(target: "cordial::cache", crates = crates.len() as u64, "the records of the crates' maps are about to be made");
        {
            let _records = crate::Segment::begin("crate_records");
            ra_ap_hir_def::nameres::prime_crate_records(&self.db, &crates);
        }
        let held = |db: &mut ra_ap_ide_db::RootDatabase, name: &str| salsa::Database::memo_keys(db, &[name]);
        let impls = held(&mut self.db, "ImplItems::of_");
        let traits = held(&mut self.db, "TraitItems::query_with_diagnostics_");
        let enums = held(&mut self.db, "EnumVariants::of_");
        let blocks = held(&mut self.db, "block_def_map");
        tracing::info!(
            target: "cordial::cache",
            impls = impls.len() as u64,
            traits = traits.len() as u64,
            enums = enums.len() as u64,
            blocks = blocks.len() as u64,
            "what the definition map is about to be asked whether it declares"
        );
        let db = &self.db;
        attach_db(db, || {
            // Said at each ten thousand of a kind, so that a run that stops in one says which and how far it got.
            let every = |kind: &str, at: usize, of: usize| {
                if at > 0 && at.is_multiple_of(10_000) {
                    tracing::info!(target: "cordial::cache", kind, at = at as u64, of = of as u64, "asked whether the map declares");
                }
            };
            for (at, key) in impls.iter().enumerate() {
                every("impls", at, impls.len());
                let _ = impl_declaration(db, ImplId::from_id(*key)).is_declared();
            }
            for (at, key) in traits.iter().enumerate() {
                every("traits", at, traits.len());
                let _ = trait_declaration(db, TraitId::from_id(*key)).is_declared();
            }
            for (at, key) in enums.iter().enumerate() {
                every("enums", at, enums.len());
                let _ = enum_declaration(db, EnumId::from_id(*key)).is_declared();
            }
            for (at, key) in blocks.iter().enumerate() {
                every("blocks", at, blocks.len());
                let _ = block_declaration(db, BlockId::from_id(*key)).is_declared();
            }
        });
        tracing::info!(target: "cordial::cache", "the map has been asked what it declares");
    }

    /// Forget the saved queries that are keyed by an impl, a trait, an enum or a block that the definition map no
    /// longer has: they are the flipped state's, and verifying one runs it against a module that is gone. Said for
    /// each kind, how many are held and how many are not declared.
    #[instrument(level = "debug", skip(self))]
    pub(super) fn forget_undeclared_roots(&mut self) {
        use ra_ap_hir_def::declaration::{
            block_declaration, enum_declaration, enum_module_in_force, impl_declaration, impl_module_in_force,
            trait_declaration, trait_module_in_force,
        };
        use ra_ap_hir_def::{BlockId, EnumId, ImplId, TraitId};
        use salsa::plumbing::FromId as _;
        let _forget = crate::Segment::begin("forget_undeclared");
        let started = std::time::Instant::now();
        let held = |db: &mut ra_ap_ide_db::RootDatabase, name: &str| {
            salsa::Database::memo_keys(db, &[name])
        };
        let impls = held(&mut self.db, "ImplItems::of_");
        let traits = held(&mut self.db, "TraitItems::query_with_diagnostics_");
        let enums = held(&mut self.db, "EnumVariants::of_");
        let blocks = held(&mut self.db, "block_def_map");
        let db = &self.db;
        // What is not declared in a module the map has is kept: it is what a flip made in the ordinary build's modules (a macro call only the flip declares, and what it made),
        // its queries ask the map that has the module, and it is what the next run's flip in would make again. What is in a module the map does not have is forgotten: verifying
        // it asks a map that has no such module.
        let (dead_impls, dead_traits, dead_enums, dead_blocks) = attach_db(db, || {
            let dead = |keys: &[salsa::Id], gone: &dyn Fn(salsa::Id) -> bool| -> Vec<salsa::Id> {
                keys.iter().copied().filter(|key| gone(*key)).collect()
            };
            (
                dead(&impls, &|key| {
                    let implementation = ImplId::from_id(key);
                    !impl_declaration(db, implementation).is_declared() && !impl_module_in_force(db, implementation)
                }),
                dead(&traits, &|key| {
                    let declared_trait = TraitId::from_id(key);
                    !trait_declaration(db, declared_trait).is_declared() && !trait_module_in_force(db, declared_trait)
                }),
                dead(&enums, &|key| {
                    let declared_enum = EnumId::from_id(key);
                    !enum_declaration(db, declared_enum).is_declared() && !enum_module_in_force(db, declared_enum)
                }),
                dead(&blocks, &|key| !block_declaration(db, BlockId::from_id(key)).is_declared()),
            )
        });
        let mut all = Vec::new();
        for dead in [&dead_impls, &dead_traits, &dead_enums, &dead_blocks] {
            all.extend(dead.iter().copied());
        }
        // Why each undeclared block is not declared, before the forget takes what says so: gone (and how), or in a
        // module the map does not have.
        let reasons = {
            let db = &self.db;
            attach_db(db, || {
                let mut counted: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
                for key in &dead_blocks {
                    if let ra_ap_hir_def::declaration::Declaration::Absent(absence) =
                        ra_ap_hir_def::declaration::block_declaration(db, BlockId::from_id(*key))
                    {
                        *counted.entry(format!("{absence:?}")).or_default() += 1;
                    }
                }
                counted.iter().map(|(reason, count)| format!("{reason}={count}")).collect::<Vec<_>>().join(" ")
            })
        };
        let before = self.revision();
        let forgotten = salsa::Database::forget_memos_for_inputs(&mut self.db, &all);
        tracing::info!(
            target: "cordial::eviction",
            revision_before = ?before,
            revision_after = ?self.revision(),
            blocks_absent_because = %reasons,
            impls = impls.len() as u64,
            impls_undeclared = dead_impls.len() as u64,
            traits = traits.len() as u64,
            traits_undeclared = dead_traits.len() as u64,
            enums = enums.len() as u64,
            enums_undeclared = dead_enums.len() as u64,
            blocks = blocks.len() as u64,
            blocks_undeclared = dead_blocks.len() as u64,
            forgotten,
            micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            "saved queries keyed by what the definition map no longer declares are forgotten"
        );
    }

    fn module_hashes(&self, krate: InputCrate) -> HashMap<u64, u64> {
        attach_db(&self.db, || {
            module_fingerprints(&self.db, krate)
                .into_iter()
                .map(|module| (module.key, module.data))
                .collect()
        })
    }

    /// Say how many modules of the local crates the flipped cfg changed, added and removed against the ordinary
    /// ones: the definition work that was needed, whatever was done.
    #[instrument(level = "debug", skip(self, baseline))]
    pub(super) fn audit_flip(&self, baseline: &HashMap<InputCrate, HashMap<u64, u64>>, context: &SemanticContextKey) {
        let _audit = crate::Segment::begin("audit");
        let (mut modules, mut changed, mut added, mut removed, mut crates) = (0u64, 0u64, 0u64, 0u64, 0u64);
        for (krate, before) in baseline {
            let after = self.module_hashes(*krate);
            let different = after
                .iter()
                .filter(|(key, hash)| before.get(key).is_some_and(|old| old != *hash))
                .count() as u64;
            let new = after.keys().filter(|key| !before.contains_key(key)).count() as u64;
            let gone = before.keys().filter(|key| !after.contains_key(key)).count() as u64;
            modules += after.len() as u64;
            changed += different;
            added += new;
            removed += gone;
            crates += u64::from(different + new + gone > 0);
        }
        tracing::info!(
            target: "cordial::def_map",
            %context,
            modules,
            modules_changed = changed,
            modules_added = added,
            modules_removed = removed,
            crates_changed = crates,
            "the definition maps of a flipped context against the ordinary ones"
        );
    }

    /// Write `options` as the crate's cfg when it is not what it holds: an input is not compared to its old value,
    /// so writing an equal one would make everything that read it stale. Whether it was written.
    fn write_cfg(&mut self, krate: InputCrate, options: CfgOptions) -> bool {
        if *krate.cfg_options(&self.db) == options {
            return false;
        }
        krate
            .set_cfg_options(&mut self.db)
            .with_durability(Durability::LOW)
            .to(options);
        true
    }
}
