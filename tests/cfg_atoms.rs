//! Cfg changes must produce the same semantic answers as a fresh database.
//!
//! Definition maps are saved as whole maps. These tests exercise declarations, macros, block
//! maps and Cordial's file harvesting through the current APIs. Context transitions and their
//! outstanding item-tree regression are covered by `context_flips`.

use ra_ap_cfg::CfgOptions;
use ra_ap_hir_def::expr_store::body::Body;
use ra_ap_hir_def::nameres::crate_def_map;
use ra_ap_hir_def::{DefWithBodyId, ModuleDefId};
use ra_ap_hir_expand::intern::Symbol;
use ra_ap_hir_ty::method_resolution::{InherentImpls, TraitImpls};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{
    AbsPathBuf, Crate, CrateGraphBuilder, CrateName, CrateOrigin, CrateWorkspaceData,
    DependencyBuilder, Env, FileChange, FileId, FileSet, SourceRoot, VfsPath,
};
use ra_ap_ide_db::span::Edition;
use salsa::Setter;
use std::sync::{Arc, Mutex};
use tracing_subscriber::layer::SubscriberExt;

static SERIAL: Mutex<()> = Mutex::new(());

fn flag(cfg: &mut CfgOptions, name: &str) {
    cfg.insert_key_value(Symbol::intern("feature"), Symbol::intern(name));
}

/// A crate of `files`, the first being the root, with `cfg` set.
fn crate_of(files: &[(&str, &str)], cfg: CfgOptions) -> (RootDatabase, Crate) {
    let mut db = RootDatabase::default();
    let mut graph = CrateGraphBuilder::default();
    let mut set = FileSet::default();
    let mut change = FileChange::default();
    for (id, (name, text)) in files.iter().enumerate() {
        let file = FileId::from_raw(u32::try_from(id).unwrap());
        set.insert(file, VfsPath::new_virtual_path(format!("/{name}")));
        change.change_file(file, Some((*text).to_owned()));
    }
    let root = graph.add_crate_root(
        FileId::from_raw(0),
        Edition::CURRENT,
        None,
        None,
        cfg,
        None,
        Env::default(),
        CrateOrigin::Local {
            repo: None,
            name: None,
        },
        Vec::new(),
        ra_ap_ide_db::base_db::TargetKind::Lib {
            is_proc_macro: false,
        },
        triomphe::Arc::new(AbsPathBuf::assert("/".into())),
        triomphe::Arc::new(CrateWorkspaceData {
            target: Err("fixture has no target".into()),
            toolchain: None,
        }),
    );
    change.set_roots(vec![SourceRoot::new_local(set)]);
    change.set_crate_graph(graph);
    let crates = change.apply(&mut db).unwrap();
    let krate = crates[&root];
    (db, krate)
}

fn function_ids(
    db: &RootDatabase,
    krate: Crate,
) -> std::collections::BTreeMap<String, ra_ap_hir_def::FunctionId> {
    use ra_ap_hir_def::signatures::FunctionSignature;
    crate_def_map(db, krate)
        .modules()
        .flat_map(|(_, module)| module.scope.declarations().collect::<Vec<_>>())
        .filter_map(|def| match def {
            ModuleDefId::FunctionId(id) => {
                Some((FunctionSignature::of(db, id).name.as_str().to_owned(), id))
            }
            _ => None,
        })
        .collect()
}

fn what_the_map_says(db: &RootDatabase, krate: Crate) -> std::collections::BTreeMap<String, u64> {
    let fingerprint = ra_ap_hir_def::nameres::stable::def_map_fingerprint(db, krate);
    assert_eq!(
        fingerprint.volatile, 0,
        "fixture must have a stable fingerprint"
    );
    [("whole definition map".to_owned(), fingerprint.hash)].into()
}

const OF_EVERY_KIND: [(&str, &str); 15] = [
    (
        "lib.rs",
        "mod plain;\n#[cfg(feature = \"a\")]\nmod gated;\nmod user;\nmod globber;\npub mod nested;\n\
         mod macro_user;\nmod empty;\nmod globber_of_empty;\n\
         #[macro_use]\nmod mm;\nmod uses_mm;\n#[path = \"elsewhere.rs\"]\nmod renamed;\nmod traits;\nmod impls;\n\
         pub mod inline { #[cfg(feature = \"a\")] pub fn only_a() {} pub mod deeper { pub fn d() {} } pub use self::deeper::*; }\n\
         macro_rules! shout { ($e:expr) => { $e + 1 }; }\n\
         #[cfg(feature = \"b\")]\n#[macro_export]\nmacro_rules! make_items { () => { pub fn made() {} }; }\n\
         pub use plain::exported;\n#[cfg(feature = \"a\")]\npub use gated::from_gated;\npub fn root() -> u32 { shout!(1) }\n",
    ),
    (
        "plain.rs",
        "pub fn exported() {}\npub struct P;\nimpl P { pub fn go(&self) {} }\n",
    ),
    (
        "gated.rs",
        "pub fn from_gated() {}\npub mod inner { pub fn deep() {} }\n#[cfg(feature = \"b\")]\npub fn also_b() {}\n",
    ),
    (
        "user.rs",
        "use crate::plain::P;\nuse crate::gated::inner::deep as d;\npub fn u(p: P) { p.go(); }\n",
    ),
    (
        "globber.rs",
        "pub use crate::plain::*;\n#[cfg(feature = \"a\")]\npub use crate::gated::*;\n",
    ),
    (
        "nested.rs",
        "pub mod one;\npub mod two { pub fn t() {} }\n#[cfg(feature = \"b\")]\npub fn nested_b() {}\n",
    ),
    ("nested/one.rs", "pub fn o() {}\n"),
    // Calls a macro that the root defines only under `b`, by a path: it has no textual scope to inherit.
    ("macro_user.rs", "crate::make_items!();\n"),
    // Has nothing until `b`, and what imports everything from it does not change.
    ("empty.rs", "#[cfg(feature = \"b\")]\npub fn appears() {}\n"),
    ("globber_of_empty.rs", "pub use crate::empty::*;\n"),
    // A macro in a module that `#[macro_use]` makes visible to the ones after it, and a module that calls it.
    (
        "mm.rs",
        "macro_rules! from_mm { () => { pub fn from_mm() {} }; }\n#[cfg(feature = \"b\")]\nmacro_rules! only_with_b { () => { pub fn b_only() {} }; }\n",
    ),
    (
        "uses_mm.rs",
        "from_mm!();\n#[cfg(feature = \"b\")]\nonly_with_b!();\n",
    ),
    (
        "elsewhere.rs",
        "pub fn moved() {}\n#[cfg(feature = \"a\")]\npub fn moved_a() {}\n",
    ),
    (
        "traits.rs",
        "pub trait Speak { fn speak(&self) {} }\n#[cfg(feature = \"a\")]\npub trait OnlyA {}\n",
    ),
    (
        "impls.rs",
        "use crate::traits::Speak;\nuse crate::plain::P;\nimpl Speak for P {}\n#[cfg(feature = \"a\")]\nimpl crate::traits::OnlyA for P {}\n",
    ),
];

#[test]
fn a_map_made_again_after_flips_is_the_map_made_from_scratch() {
    let _serial = SERIAL.lock().unwrap();
    cordial::init_tracing();
    let with = |atoms: &[&str]| {
        let mut cfg = CfgOptions::default();
        for atom in atoms {
            flag(&mut cfg, atom);
        }
        cfg
    };
    // Flips in every direction: on, more on, one off, all off, a different one.
    let sequence: [&[&str]; 6] = [&[], &["a"], &["a", "b"], &["b"], &[], &["a"]];
    let (mut flipped, krate) = crate_of(&OF_EVERY_KIND, with(sequence[0]));
    let _ = crate_def_map(&flipped, krate);
    for step in &sequence[1..] {
        krate.set_cfg_options(&mut flipped).to(with(step));
        let again = what_the_map_says(&flipped, krate);

        let (fresh_db, fresh) = crate_of(&OF_EVERY_KIND, with(step));
        let scratch = what_the_map_says(&fresh_db, fresh);
        let differing: Vec<&String> = again
            .iter()
            .filter(|(path, said)| scratch.get(*path) != Some(*said))
            .map(|(path, _)| path)
            .chain(scratch.keys().filter(|path| !again.contains_key(*path)))
            .collect();
        assert!(
            differing.is_empty(),
            "the map made again for {step:?} is not the one made from scratch: {differing:?} differ"
        );
    }
}

/// Two crates: `dep`, with `dep_cfg`, and `app`, with `app_cfg`, which depends on it as `dep`.
fn two_crates(
    dep_files: &[(&str, &str)],
    app_files: &[(&str, &str)],
    dep_cfg: CfgOptions,
    app_cfg: CfgOptions,
) -> (RootDatabase, Crate, Crate) {
    two_crates_of_origin(
        dep_files,
        app_files,
        dep_cfg,
        app_cfg,
        CrateOrigin::Local {
            repo: None,
            name: None,
        },
    )
}

/// [`two_crates`], with `dep` of the origin given: a library's cfg is never flipped.
fn two_crates_of_origin(
    dep_files: &[(&str, &str)],
    app_files: &[(&str, &str)],
    dep_cfg: CfgOptions,
    app_cfg: CfgOptions,
    dep_origin: CrateOrigin,
) -> (RootDatabase, Crate, Crate) {
    let mut db = RootDatabase::default();
    let mut graph = CrateGraphBuilder::default();
    let mut set = FileSet::default();
    let mut change = FileChange::default();
    let mut next = 0u32;
    let mut roots = Vec::new();
    for (directory, files, cfg, origin) in [
        ("dep", dep_files, dep_cfg, dep_origin.clone()),
        (
            "app",
            app_files,
            app_cfg,
            CrateOrigin::Local {
                repo: None,
                name: None,
            },
        ),
    ] {
        let first = next;
        for (name, text) in files {
            let file = FileId::from_raw(next);
            next += 1;
            set.insert(
                file,
                VfsPath::new_virtual_path(format!("/{directory}/{name}")),
            );
            change.change_file(file, Some((*text).to_owned()));
        }
        roots.push(graph.add_crate_root(
            FileId::from_raw(first),
            Edition::CURRENT,
            None,
            None,
            cfg,
            None,
            Env::default(),
            origin,
            Vec::new(),
            ra_ap_ide_db::base_db::TargetKind::Lib {
                is_proc_macro: false,
            },
            triomphe::Arc::new(AbsPathBuf::assert("/".into())),
            triomphe::Arc::new(CrateWorkspaceData {
                target: Err("fixture has no target".into()),
                toolchain: None,
            }),
        ));
    }
    graph
        .add_dep(
            roots[1],
            DependencyBuilder::new(CrateName::new("dep").unwrap(), roots[0]),
        )
        .unwrap();
    change.set_roots(vec![SourceRoot::new_local(set)]);
    change.set_crate_graph(graph);
    let crates = change.apply(&mut db).unwrap();
    let (dep, app) = (crates[&roots[0]], crates[&roots[1]]);
    (db, dep, app)
}

/// What an app makes of a dependency whose cfg flips: it imports from it, calls its macros, and globs it.
const DEP: [(&str, &str); 2] = [
    (
        "lib.rs",
        "pub mod inner;\n#[cfg(feature = \"a\")]\npub fn gated() {}\npub fn always() {}\n\
         #[cfg(feature = \"a\")]\n#[macro_export]\nmacro_rules! from_dep { () => { pub fn from_the_macro() {} }; }\n",
    ),
    (
        "inner.rs",
        "#[cfg(feature = \"a\")]\npub struct OnlyA;\npub struct Both;\n",
    ),
];

const APP: [(&str, &str); 4] = [
    (
        "lib.rs",
        "mod uses;\nmod globs;\nmod macros;\nmod untouched;\n",
    ),
    (
        "uses.rs",
        "pub use dep::gated;\npub use dep::always;\npub use dep::inner::OnlyA;\npub use dep::inner::Both;\n",
    ),
    ("globs.rs", "pub use dep::*;\n"),
    ("macros.rs", "dep::from_dep!();\n"),
];

#[test]
fn a_map_made_again_after_its_dependency_flips_is_the_map_made_from_scratch() {
    let _serial = SERIAL.lock().unwrap();
    cordial::init_tracing();
    let with = |atoms: &[&str]| {
        let mut cfg = CfgOptions::default();
        for atom in atoms {
            flag(&mut cfg, atom);
        }
        cfg
    };
    // `untouched.rs` does not exist: an unresolved module, which only the files can change.
    let (mut flipped, dep, app) = two_crates(&DEP, &APP, with(&[]), with(&[]));
    let _ = crate_def_map(&flipped, app);
    for step in [&["a"][..], &[], &["a"]] {
        dep.set_cfg_options(&mut flipped).to(with(step));
        let again = what_the_map_says(&flipped, app);
        let (fresh_db, _, fresh) = two_crates(&DEP, &APP, with(step), with(&[]));
        let scratch = what_the_map_says(&fresh_db, fresh);
        let differing: Vec<&String> = again
            .iter()
            .filter(|(path, said)| scratch.get(*path) != Some(*said))
            .map(|(path, _)| path)
            .collect();
        if !differing.is_empty() {
            let said = |db: &RootDatabase, krate: Crate| {
                let mut lines: Vec<String> = crate_def_map(db, krate)
                    .diagnostics()
                    .iter()
                    .map(|d| format!("{:?}", d.kind))
                    .collect();
                lines.sort();
                lines
            };
            panic!(
                "the app's map made again with the dependency at {step:?} is not the one made from scratch: \
                 {differing:?} differ\nmade again: {:#?}\nfrom scratch: {:#?}",
                said(&flipped, app),
                said(&fresh_db, fresh)
            );
        }
    }
}

#[test]
fn a_dependency_change_is_seen_after_the_apps_own_cfg_changed() {
    let _serial = SERIAL.lock().unwrap();
    cordial::init_tracing();
    let with = |atoms: &[&str]| {
        let mut cfg = CfgOptions::default();
        for atom in atoms {
            flag(&mut cfg, atom);
        }
        cfg
    };
    let mut app_files: Vec<(&str, &str)> = APP.to_vec();
    app_files[0] = (
        "lib.rs",
        "mod uses;\nmod globs;\nmod macros;\nmod untouched;\n#[cfg(feature = \"x\")]\npub fn mine() {}\n",
    );
    let (mut flipped, dep, app) = two_crates(&DEP, &app_files, with(&[]), with(&[]));
    let _ = crate_def_map(&flipped, app);
    // Change the app independently before changing its dependency: both inputs must be reflected.
    app.set_cfg_options(&mut flipped).to(with(&["x"]));
    let _ = what_the_map_says(&flipped, app);
    // Then the dependency changes. The app's map must be made again, and be the one made from scratch.
    dep.set_cfg_options(&mut flipped).to(with(&["a"]));
    let again = what_the_map_says(&flipped, app);
    let (fresh_db, _, fresh) = two_crates(&DEP, &app_files, with(&["a"]), with(&["x"]));
    let scratch = what_the_map_says(&fresh_db, fresh);
    let differing: Vec<&String> = again
        .iter()
        .filter(|(path, said)| scratch.get(*path) != Some(*said))
        .map(|(path, _)| path)
        .collect();
    assert!(
        differing.is_empty(),
        "the app's map, made again for its own change and then for the dependency's, is not the one made from scratch: {differing:?} differ"
    );
}

fn atoms(names: &[&str]) -> CfgOptions {
    let mut cfg = CfgOptions::default();
    for name in names {
        flag(&mut cfg, name);
    }
    cfg
}

/// The reasons the crate's map was made again as it was flipped from `before` to `after`, and the check that it is
/// the map made from scratch under `after`.
const GATED_BLOCK: [(&str, &str); 2] = [
    (
        "lib.rs",
        "#[cfg(feature = \"a\")]\nmod proofs;\npub fn plain() {}\n",
    ),
    (
        "proofs.rs",
        "pub fn inside() { { struct B; unknown_macro!(); } }\n",
    ),
];

#[test]
fn the_modules_of_a_blocks_map_are_the_blocks_and_not_the_crates() {
    let _serial = SERIAL.lock().unwrap();
    let (db, krate) = crate_of(&GATED_BLOCK, atoms(&["a"]));
    let inside = function_ids(&db, krate)["inside"];
    let (body, _) = Body::with_source_map(&db, DefWithBodyId::FunctionId(inside));
    let block = body
        .blocks(&db)
        .map(|(block, _)| block)
        .next()
        .expect("the function has a block with an item");
    let in_crate = crate_def_map(&db, krate).modules().count();
    let in_block: Vec<_> = ra_ap_hir_def::nameres::block_def_map(&db, block)
        .modules()
        .map(|(module, _)| module.block(&db))
        .collect();
    assert!(in_crate > 1, "the crate has modules of its own: {in_crate}");
    assert_eq!(
        in_block,
        [Some(block)],
        "a block's map holds the block's module and no module of the crate"
    );
}

fn impls_of(db: &RootDatabase, krate: Crate) -> (String, String) {
    ra_ap_hir::attach_db(db, || {
        (
            format!("{:?}", InherentImpls::for_crate(db, krate)),
            format!("{:?}", TraitImpls::for_crate(db, krate)),
        )
    })
}

/// An atom that gates an impl makes the impls of the crate what they are with it on, and an atom that gates a function does not collect them again:
/// a flip that does not run the collection again must be one that does not change what it collects.
#[test]
fn a_flip_that_gates_an_impl_changes_the_impls_of_the_crate() {
    let _serial = SERIAL.lock().unwrap();
    let text = "pub struct Plain;\npub trait Marker {}\n#[cfg(feature = \"a\")]\nimpl Plain { pub fn gated(&self) {} }\n#[cfg(feature = \"a\")]\nimpl Marker for Plain {}\n";
    let (mut db, krate) = crate_of(&[("lib.rs", text)], CfgOptions::default());
    let off = impls_of(&db, krate);
    krate.set_cfg_options(&mut db).to(atoms(&["a"]));
    let on = impls_of(&db, krate);
    assert_ne!(
        off.0, on.0,
        "the inherent impl the atom gates is collected once it is on: {off:?} {on:?}"
    );
    assert_ne!(
        off.1, on.1,
        "the trait impl the atom gates is collected once it is on: {off:?} {on:?}"
    );
    krate.set_cfg_options(&mut db).to(CfgOptions::default());
    assert_eq!(
        impls_of(&db, krate),
        off,
        "and it is what it was with the atom off again"
    );
}

fn modules_of_a_file(
    db: &dyn ra_ap_ide_db::base_db::SourceDatabase,
    krate: Crate,
    file: FileId,
) -> usize {
    crate_def_map(db, krate).modules_for_file(db, file).count()
}

#[test]
fn the_modules_of_a_file_are_still_found_when_a_flip_adds_a_module_to_it_and_when_it_takes_it_away()
{
    let _serial = SERIAL.lock().unwrap();
    let sources = [
        ("lib.rs", "mod f0;\n#[cfg(feature = \"a\")]\nmod extra;\n"),
        ("f0.rs", "pub fn x() {}\n"),
        ("extra.rs", "pub fn y() {}\n"),
    ];
    let (mut db, krate) = crate_of(&sources, CfgOptions::default());
    let (lib, f0, extra) = (
        FileId::from_raw(0),
        FileId::from_raw(1),
        FileId::from_raw(2),
    );
    let modules =
        |db: &RootDatabase| [lib, f0, extra].map(|file| modules_of_a_file(db, krate, file));
    assert_eq!(modules(&db), [1, 1, 0], "before: `extra` is not declared");
    krate.set_cfg_options(&mut db).to(atoms(&["a"]));
    assert_eq!(
        modules(&db),
        [1, 1, 1],
        "the flip adds the module of `extra.rs`, and the others are as they were"
    );
    krate.set_cfg_options(&mut db).to(CfgOptions::default());
    assert_eq!(modules(&db), [1, 1, 0], "and putting it back takes it away");
}

fn infer_bodies(db: &RootDatabase, krate: Crate) {
    let functions: Vec<_> = crate_def_map(db, krate)
        .modules()
        .flat_map(|(_, module)| module.scope.declarations().collect::<Vec<_>>())
        .filter_map(|def| match def {
            ModuleDefId::FunctionId(id) => Some(DefWithBodyId::from(id)),
            _ => None,
        })
        .collect();
    for function in functions {
        let _ = ra_ap_hir_ty::InferenceResult::of(db, function);
    }
}

fn macro_modules(modules: usize) -> Vec<(String, String)> {
    let mut files = vec![(
        "lib.rs".to_owned(),
        String::from(
            "macro_rules! define { ($name:ident) => { pub fn $name() -> u32 { 1 } }; }\n\
             macro_rules! twice { ($e:expr) => { $e + $e }; }\n",
        ) + &(0..modules)
            .map(|m| format!("mod m{m};\n"))
            .collect::<String>(),
    )];
    for m in 0..modules {
        let gate = if m == 0 {
            "#[cfg(feature = \"a\")]\n"
        } else {
            ""
        };
        files.push((
            format!("m{m}.rs"),
            format!(
                "{gate}define!(made_{m});\n{gate}pub fn uses_{m}() -> u32 {{ twice!({m}) }}\n\
                 pub fn plain_{m}() -> u32 {{ twice!(2) }}\n"
            ),
        ));
    }
    files
}

/// What executes in each step of what a flipped pass does, over a crate of `modules` modules: the flip and the
/// reading of what it changed, then the ordinary cfg back with what the flip changed forgotten and everything read
/// again.
#[test]
fn the_counters_say_what_started_a_revision_what_was_written_and_what_a_walk_found() {
    let _serial = SERIAL.lock().unwrap();
    let files = macro_modules(4);
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    let (mut db, krate) = crate_of(&borrowed, CfgOptions::default());
    infer_bodies(&db, krate);
    let start = salsa::plumbing::current_revision(&db);
    let (revisions, writes, memos, outcomes) = (
        salsa::revisions_started(),
        salsa::input_writes().get("Crate").copied().unwrap_or(0),
        salsa::deep_verifications().0,
        salsa::deep_verification_outcomes(),
    );

    // A write is a revision, and says which input it wrote.
    krate.set_cfg_options(&mut db).to(atoms(&["a"]));
    assert_eq!(
        salsa::revisions_started() - revisions,
        1,
        "a write starts a revision"
    );
    assert_eq!(
        salsa::input_writes().get("Crate").copied().unwrap_or(0) - writes,
        1,
        "and is a write of the crate"
    );

    // What is read after it is walked, and every walk finds the memo as it was or finds a change.
    infer_bodies(&db, krate);
    let walked = salsa::deep_verifications().0 - memos;
    let (unchanged, changed) = (
        salsa::deep_verification_outcomes().0 - outcomes.0,
        salsa::deep_verification_outcomes().1 - outcomes.1,
    );
    assert!(
        walked > 0 && unchanged > 0,
        "the bodies are walked and most are as they were: {walked} {unchanged}"
    );
    assert_eq!(
        unchanged + changed,
        walked,
        "each walk finds one or the other"
    );
    assert!(
        salsa::deep_unchanged_by_ingredient()
            .get("Body::of_")
            .copied()
            .unwrap_or(0)
            > 0,
        "and the walks that found nothing are said by query"
    );

    // A forget is a revision too.
    let before = salsa::revisions_started();
    let forgotten = <dyn salsa::Database>::forget_memos_changed_after(&mut db, start);
    assert!(forgotten > 0, "the flip made something");
    assert_eq!(
        salsa::revisions_started() - before,
        1,
        "forgetting starts a revision"
    );
}

/// What a segment said: its label, how many revisions started in it, how many inputs were written, and which.
type SaidOfRevisions = (String, u64, u64, String);

#[derive(Clone, Default)]
struct SegmentSaid(Arc<Mutex<Vec<SaidOfRevisions>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for SegmentSaid {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Fields {
            label: String,
            writes_top: String,
            revisions: u64,
            writes: u64,
        }
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                match field.name() {
                    "label" => self.label = format!("{value:?}"),
                    "writes_top" => {
                        self.writes_top = format!("{value:?}").trim_matches('"').to_owned()
                    }
                    _ => {}
                }
            }
            fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                match field.name() {
                    "revisions" => self.revisions = value,
                    "writes" => self.writes = value,
                    _ => {}
                }
            }
        }
        if event.metadata().target() == "cordial::segment" {
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0.lock().unwrap().push((
                fields.label,
                fields.revisions,
                fields.writes,
                fields.writes_top,
            ));
        }
    }
}

#[test]
fn a_region_says_how_many_revisions_started_in_it_and_which_inputs_were_written() {
    let _serial = SERIAL.lock().unwrap();
    let said = SegmentSaid::default();
    let subscriber = tracing_subscriber::registry().with(said.clone());
    tracing::subscriber::with_default(subscriber, || {
        let (mut db, krate) = crate_of(&[("lib.rs", "pub fn f() {}\n")], CfgOptions::default());
        {
            let _quiet = cordial::Segment::begin("quiet");
            infer_bodies(&db, krate);
        }
        {
            let _outer = cordial::Segment::begin("outer");
            let _written = cordial::Segment::begin("written");
            krate.set_cfg_options(&mut db).to(atoms(&["a"]));
            krate.set_cfg_options(&mut db).to(atoms(&["b"]));
        }
    });
    let said = said.0.lock().unwrap().clone();
    let of = |label: &str| {
        said.iter()
            .find(|(said, ..)| said == label)
            .cloned()
            .unwrap()
    };
    assert_eq!(
        (of("quiet").1, of("quiet").2),
        (0, 0),
        "a region that writes nothing starts no revision: {said:?}"
    );
    assert_eq!(
        (of("outer/written").1, of("outer/written").2),
        (2, 2),
        "two writes are two revisions: {said:?}"
    );
    assert_eq!(
        of("outer/written").3,
        "Crate=2",
        "and the input is named: {said:?}"
    );
    assert_eq!(
        of("outer").1,
        2,
        "a region holds what the ones in it did: {said:?}"
    );
}

/// What a query that is running has read so far, said from inside it.
#[salsa::tracked(returns(clone))]
fn what_a_query_read(
    db: &dyn ra_ap_ide_db::base_db::SourceDatabase,
    krate: Crate,
) -> Vec<(String, u64)> {
    let _ = crate_def_map(db, krate);
    let in_order: Vec<String> = salsa::current_query_inputs_in_order()
        .into_iter()
        .map(|(name, _)| name.to_owned())
        .collect();
    assert_eq!(
        in_order.first().map(String::as_str),
        Some("crate_local_def_map"),
        "it read the map first: {in_order:?}"
    );
    salsa::current_query_inputs()
        .into_iter()
        .map(|(name, count)| (name.to_owned(), count))
        .collect()
}

#[test]
fn a_query_can_say_what_it_has_read_so_far() {
    let _serial = SERIAL.lock().unwrap();
    let (db, krate) = crate_of(&[("lib.rs", "pub fn f() {}\n")], CfgOptions::default());
    let read = what_a_query_read(&db, krate);
    assert!(
        read.iter()
            .any(|(name, count)| name == "crate_local_def_map" && *count >= 1),
        "it read the definition map of the crate, which it says by name: {read:?}"
    );
    assert!(
        salsa::current_query_inputs().is_empty(),
        "outside any query there is nothing it has read"
    );
}

fn declared_in_the_root_after_a_comment_edit(
    lib: &str,
    definitions: &str,
) -> (Vec<String>, Vec<String>) {
    let (mut db, krate) = crate_of(
        &[("lib.rs", lib), ("defs.rs", definitions)],
        CfgOptions::default(),
    );
    let declared = |db: &RootDatabase| {
        let map = crate_def_map(db, krate);
        let root = map.modules().next().expect("the root").1;
        let mut names: Vec<String> = root
            .scope
            .entries()
            .filter(|(_, found)| found.values.is_some())
            .map(|(name, _)| name.as_str().to_owned())
            .collect();
        names.sort();
        names
    };
    let before = declared(&db);
    let mut change = FileChange::default();
    change.change_file(
        FileId::from_raw(1),
        Some(format!("// said again\n{definitions}")),
    );
    let _ = change.apply(&mut db);
    (before, declared(&db))
}

#[test]
fn a_macro_imported_by_macro_use_still_expands_in_the_root() {
    let _serial = SERIAL.lock().unwrap();
    let (before, after) = declared_in_the_root_after_a_comment_edit(
        "#[macro_use]\nmod defs;\nmade_by_it!();\n",
        "macro_rules! made_by_it { () => { pub fn made() {} } }\n",
    );
    assert_eq!(
        before,
        ["made"],
        "not vacuous: the call declares the function"
    );
    assert_eq!(after, before);
}

#[test]
fn an_exported_macro_still_expands_in_the_root() {
    let _serial = SERIAL.lock().unwrap();
    let (before, after) = declared_in_the_root_after_a_comment_edit(
        "mod defs;\ncrate::made_by_it!();\n",
        "#[macro_export]\nmacro_rules! made_by_it { () => { pub fn made() {} } }\n",
    );
    assert_eq!(
        before,
        ["made"],
        "not vacuous: the call declares the function"
    );
    assert_eq!(after, before);
}

fn what_the_macros_make(db: &RootDatabase, krate: Crate) -> Vec<String> {
    let map = crate_def_map(db, krate);
    let mut said: Vec<String> = map
        .modules()
        .map(|(_, module)| {
            let mut names: Vec<String> = module
                .scope
                .entries()
                .filter(|(_, found)| found.values.is_some() || found.macros.is_some())
                .map(|(name, found)| {
                    format!(
                        "{}{}{}",
                        name.as_str(),
                        if found.values.is_some() { " value" } else { "" },
                        if found.macros.is_some() { " macro" } else { "" }
                    )
                })
                .collect();
            names.sort();
            let mut textual: Vec<String> = module
                .scope
                .legacy_macros()
                .map(|(name, found)| format!("{} x{}", name.as_str(), found.len()))
                .collect();
            textual.sort();
            format!(
                "{:?}: names {names:?} textual {textual:?}",
                module.origin.file_id().map(|file| file.file_id(db).index())
            )
        })
        .collect();
    said.sort();
    said.push(format!(
        "definitions mapped to macros: {}",
        map.macro_def_to_macro_id.len()
    ));
    said
}

fn made_again_after_a_comment_edit(files: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
    let (mut db, krate) = crate_of(files, CfgOptions::default());
    let _ = what_the_macros_make(&db, krate);
    let edited = format!("// said again\n{}", files[1].1);
    let mut change = FileChange::default();
    change.change_file(FileId::from_raw(1), Some(edited.clone()));
    let _ = change.apply(&mut db);
    let again = what_the_macros_make(&db, krate);
    let mut fresh_files = files.to_vec();
    fresh_files[1].1 = &edited;
    let (fresh_db, fresh) = crate_of(&fresh_files, CfgOptions::default());
    (again, what_the_macros_make(&fresh_db, fresh))
}

const DEFINES: &str = "macro_rules! made_by_it { () => { pub fn made() {} } }\n";
const EXPORTS: &str = "#[macro_export]\nmacro_rules! made_by_it { () => { pub fn made() {} } }\n";

#[test]
fn macro_scope_after_a_comment_edit_matches_a_fresh_database() {
    let _serial = SERIAL.lock().unwrap();
    let nested_use = format!("#[macro_use]\npub mod inner {{ {DEFINES} }}\n");
    let nested_export = format!("pub mod inner {{ pub mod deeper {{ {EXPORTS} }} }}\n");
    let inner_attribute = format!("#![macro_use]\n{DEFINES}");
    let shapes: [(&str, Vec<(&str, &str)>); 6] = [
        (
            "macro_use on the declaration",
            vec![
                ("lib.rs", "#[macro_use]\nmod defs;\nmade_by_it!();\n"),
                ("defs.rs", DEFINES),
            ],
        ),
        (
            "macro_use in the module's file",
            vec![
                ("lib.rs", "mod defs;\nmade_by_it!();\n"),
                ("defs.rs", &inner_attribute),
            ],
        ),
        (
            "exported",
            vec![
                ("lib.rs", "mod defs;\ncrate::made_by_it!();\n"),
                ("defs.rs", EXPORTS),
            ],
        ),
        (
            "exported from a module two under",
            vec![
                ("lib.rs", "mod defs;\ncrate::made_by_it!();\n"),
                ("defs.rs", &nested_export),
            ],
        ),
        (
            "macro_use through two modules",
            vec![
                ("lib.rs", "#[macro_use]\nmod defs;\nmade_by_it!();\n"),
                ("defs.rs", &nested_use),
            ],
        ),
        (
            "used by a module declared after",
            vec![
                ("lib.rs", "#[macro_use]\nmod defs;\nmod user;\n"),
                ("defs.rs", DEFINES),
                ("user.rs", "made_by_it!();\n"),
            ],
        ),
    ];
    let mut wrong = Vec::new();
    for (shape, files) in &shapes {
        let (again, fresh) = made_again_after_a_comment_edit(files);
        assert!(
            fresh.iter().any(|said| said.contains("made value")),
            "not vacuous: the macro declares a function in {shape}: {fresh:#?}"
        );
        if again != fresh {
            wrong.push(format!(
                "{shape}: made again {again:#?}\nfrom scratch {fresh:#?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A macro whose body changes reaches every module that calls it, wherever it is defined and however the call finds it.
#[test]
fn a_changed_macro_body_reaches_the_modules_that_call_it() {
    let _serial = SERIAL.lock().unwrap();
    let used = format!("#![macro_use]\n{DEFINES}");
    let shapes: [(&str, Vec<(&str, &str)>); 3] = [
        (
            "macro_use on the declaration",
            vec![
                ("lib.rs", "#[macro_use]\nmod defs;\nmod user;\n"),
                ("defs.rs", DEFINES),
                ("user.rs", "made_by_it!();\n"),
            ],
        ),
        (
            "macro_use in the module's file",
            vec![
                ("lib.rs", "mod defs;\nmod user;\n"),
                ("defs.rs", &used),
                ("user.rs", "made_by_it!();\n"),
            ],
        ),
        (
            "exported",
            vec![
                ("lib.rs", "mod defs;\nmod user;\n"),
                ("defs.rs", EXPORTS),
                ("user.rs", "crate::made_by_it!();\n"),
            ],
        ),
    ];
    let mut wrong = Vec::new();
    for (shape, files) in &shapes {
        let (mut db, krate) = crate_of(files, CfgOptions::default());
        let before = what_the_macros_make(&db, krate);
        assert!(
            before.iter().any(|said| said.contains("made value")),
            "not vacuous: the call declares the function in {shape}: {before:#?}"
        );
        let edited = files[1].1.replace("fn made()", "fn remade()");
        let mut change = FileChange::default();
        change.change_file(FileId::from_raw(1), Some(edited.clone()));
        let _ = change.apply(&mut db);
        let again = what_the_macros_make(&db, krate);
        let mut fresh_files = files.clone();
        fresh_files[1].1 = &edited;
        let (fresh_db, fresh) = crate_of(&fresh_files, CfgOptions::default());
        let fresh = what_the_macros_make(&fresh_db, fresh);
        assert!(
            fresh.iter().any(|said| said.contains("remade value")),
            "not vacuous: the body is what changed in {shape}: {fresh:#?}"
        );
        if again != fresh {
            wrong.push(format!(
                "{shape}: made again {again:#?}\nfrom scratch {fresh:#?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Derive helpers imported from a dependency remain available after another module changes.
#[test]
fn derive_helpers_survive_an_edit_in_another_module() {
    use ra_ap_hir_def::{AdtId, Lookup as _};
    let _serial = SERIAL.lock().unwrap();
    {
        let dep = [(
            "lib.rs",
            "#[rustc_builtin_macro]\npub macro derive($item:item) {}\n#[rustc_builtin_macro(Default, attributes(default))]\npub macro Default($item:item) {}\n",
        )];
        let app = [
            ("lib.rs", "mod m;\n"),
            (
                "m.rs",
                "#[dep::derive(dep::Default)]\npub enum Chosen { #[default] First, Second }\n",
            ),
        ];
        let (mut db, _, krate) =
            two_crates(&dep, &app, CfgOptions::default(), CfgOptions::default());
        let helpers = |db: &RootDatabase| -> usize {
            let map = crate_def_map(db, krate);
            let found = map
                .modules()
                .flat_map(|(_, module)| module.scope.declarations())
                .find_map(|def| match def {
                    ModuleDefId::AdtId(AdtId::EnumId(id)) => Some(id),
                    _ => None,
                })
                .expect("the enum");
            let item = found.lookup(db).id.map(|it| it.upcast());
            map.derive_helpers_in_scope(item).map_or(0, <[_]>::len)
        };
        assert_eq!(helpers(&db), 1, "not vacuous: the derive brings its helper");
        // The root changes, and the module under it does not.
        let mut change = FileChange::default();
        change.change_file(
            FileId::from_raw(1),
            Some("mod m;\npub fn added() {}\n".to_owned()),
        );
        let _ = change.apply(&mut db);
        let after = helpers(&db);
        assert_eq!(after, 1, "the unchanged item retains its derive helper");
    }
}

const HARVESTED: [(&str, &str); 3] = [
    (
        "lib.rs",
        "mod m;\n#[cfg(kani)]\nmod proofs;\npub fn plain() {}\n#[cfg(kani)]\npub fn gated() {}\nmacro_rules! make { () => { pub fn made() {} } }\nmake!();\n",
    ),
    (
        "m.rs",
        "pub struct S;\nimpl S {\n    pub fn method(&self) {}\n}\n",
    ),
    ("proofs.rs", "pub fn harness() {}\n"),
];

/// The names of the functions the query says each file has, by the text at the range it gives.
fn harvested(db: &RootDatabase) -> Vec<Vec<String>> {
    use cordial::testing::functions_of_file_for_tests;
    (0..HARVESTED.len())
        .map(|index| {
            let file = FileId::from_raw(u32::try_from(index).unwrap());
            let text = ra_ap_ide_db::base_db::SourceDatabase::file_text(db, file)
                .text(db)
                .to_string();
            functions_of_file_for_tests(db, file, std::path::Path::new(HARVESTED[index].0))
                .iter()
                .map(|function| {
                    let written = &text[*function.start() as usize..*function.end() as usize];
                    written
                        .split("fn ")
                        .nth(1)
                        .and_then(|rest| rest.split(['(', '<']).next())
                        .unwrap_or(written)
                        .to_owned()
                })
                .collect()
        })
        .collect()
}

fn kani_only() -> CfgOptions {
    let mut cfg = CfgOptions::default();
    cfg.insert_atom(Symbol::intern("kani"));
    cfg
}

fn ready_to_flip(files: &[(&str, &str)]) -> (RootDatabase, Crate) {
    crate_of(files, CfgOptions::default())
}

/// Re-read the file inventory with cfg enabled and restore the ordinary input afterwards.
fn harvested_in_a_flip(db: &mut RootDatabase, krate: Crate) -> Vec<Vec<String>> {
    krate.set_cfg_options(db).to(kani_only());
    let said = harvested(db);
    krate.set_cfg_options(db).to(CfgOptions::default());
    said
}

#[test]
fn the_functions_a_file_has_are_those_its_cfg_has() {
    let _serial = SERIAL.lock().unwrap();
    let (mut db, krate) = ready_to_flip(&HARVESTED);
    // What a macro makes is not written in the file, and a file no module declares has nothing.
    let ordinary = vec![vec!["plain".to_owned()], vec!["method".to_owned()], vec![]];
    assert_eq!(harvested(&db), ordinary);
    let flipped = harvested_in_a_flip(&mut db, krate);
    assert_eq!(
        flipped,
        vec![
            vec!["plain".to_owned(), "gated".to_owned()],
            vec!["method".to_owned()],
            vec!["harness".to_owned()]
        ]
    );
    assert_eq!(
        harvested(&db),
        ordinary,
        "the flip out gives the ordinary state back"
    );
}

#[test]
fn a_function_moved_in_an_inactive_module_is_found_at_its_new_range() {
    let _serial = SERIAL.lock().unwrap();
    let (mut db, krate) = ready_to_flip(&HARVESTED);
    let first = harvested_in_a_flip(&mut db, krate);
    assert_eq!(first[2], ["harness"]);
    let moved = "pub struct Before;\npub fn harness() {}\n";
    let mut change = FileChange::default();
    change.change_file(FileId::from_raw(2), Some(moved.to_owned()));
    let _ = change.apply(&mut db);
    assert!(harvested(&db)[2].is_empty());
    krate.set_cfg_options(&mut db).to(kani_only());
    let functions = cordial::testing::functions_of_file_for_tests(
        &db,
        FileId::from_raw(2),
        std::path::Path::new("proofs.rs"),
    );
    let starts: Vec<_> = functions
        .iter()
        .map(|function| *function.start() as usize)
        .collect();
    assert_eq!(starts, [moved.find("pub fn harness").unwrap()]);
}

/// What a file has depends on what declares it, and not on its text alone.
#[test]
fn a_file_its_parent_no_longer_declares_has_no_functions_though_it_did_not_change() {
    let _serial = SERIAL.lock().unwrap();
    let (mut db, krate) = ready_to_flip(&HARVESTED);
    let first = harvested_in_a_flip(&mut db, krate);
    assert_eq!(
        first[1],
        vec!["method".to_owned()],
        "not vacuous: the module is declared"
    );
    let mut change = FileChange::default();
    change.change_file(
        FileId::from_raw(0),
        Some("#[cfg(kani)]\nmod proofs;\npub fn plain() {}\n".to_owned()),
    );
    let _ = change.apply(&mut db);
    assert_eq!(harvested(&db)[1], Vec::<String>::new(), "ordinary");
    assert_eq!(
        harvested_in_a_flip(&mut db, krate)[1],
        Vec::<String>::new(),
        "a flip's kept result is given for a module that is gone"
    );
}

/// And on what a macro written in another file declares.
#[test]
fn a_file_a_changed_macro_no_longer_declares_has_no_functions() {
    let _serial = SERIAL.lock().unwrap();
    let declares =
        "#[macro_export]\nmacro_rules! declares { () => { #[cfg(kani)] mod proofs; } }\n";
    let files = [
        ("lib.rs", "mod defs;\ncrate::declares!();\n"),
        ("defs.rs", declares),
        ("proofs.rs", "pub fn harness() {}\n"),
    ];
    let (mut db, krate) = ready_to_flip(&files);
    let in_proofs = |db: &mut RootDatabase| -> usize {
        krate.set_cfg_options(db).to(kani_only());
        let said = cordial::testing::functions_of_file_for_tests(
            db,
            FileId::from_raw(2),
            std::path::Path::new("proofs.rs"),
        )
        .len();
        krate.set_cfg_options(db).to(CfgOptions::default());
        said
    };
    let _ = crate_def_map(&db, krate);
    assert_eq!(
        in_proofs(&mut db),
        1,
        "not vacuous: the macro declares the module"
    );
    let mut change = FileChange::default();
    change.change_file(
        FileId::from_raw(1),
        Some("#[macro_export]\nmacro_rules! declares { () => {} }\n".to_owned()),
    );
    let _ = change.apply(&mut db);
    let _ = crate_def_map(&db, krate);
    assert_eq!(
        in_proofs(&mut db),
        0,
        "a flip's kept result is given for a module the macro no longer declares"
    );
}

/// Counts every query salsa executes, by name, from the event it says for each.
#[derive(Clone, Default)]
struct Runs(Arc<Mutex<std::collections::BTreeMap<String, usize>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Runs {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        if event.metadata().target() != "salsa::function::execute" {
            return;
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        let name = message
            .0
            .trim_matches('"')
            .split('(')
            .next()
            .unwrap_or_default()
            .to_owned();
        if name != "new_revision" {
            *self.0.lock().unwrap().entry(name).or_default() += 1;
        }
    }
}

impl Runs {
    fn now(&self) -> std::collections::BTreeMap<String, usize> {
        self.0.lock().unwrap().clone()
    }

    /// What ran since `before`, by name.
    fn since(
        &self,
        before: &std::collections::BTreeMap<String, usize>,
    ) -> std::collections::BTreeMap<String, usize> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(name, count)| {
                let more = count - before.get(name).copied().unwrap_or(0);
                (more > 0).then(|| (name.clone(), more))
            })
            .collect()
    }
}

/// The id map of every file of a crate that a module declares.
fn read_id_maps(db: &RootDatabase, krate: Crate) {
    let files: Vec<_> = crate_def_map(db, krate)
        .modules()
        .filter_map(|(_, module)| module.origin.file_id())
        .collect();
    for file in files {
        let _ = ra_ap_hir_expand::HirFileId::from(file).ast_id_map(db);
    }
}

/// How many id maps are made again when they are all read again after an input is written, as a flip writes one, in
/// a crate of more files than the LRU of id maps keeps (1,024), with the policy of a run or without it, and with the run short of memory or not.
fn id_maps_made_again(policy_of_a_run: bool, pressed: bool) -> usize {
    let executed = Runs::default();
    let subscriber = tracing_subscriber::registry().with(executed.clone());
    tracing::subscriber::with_default(subscriber, || {
        cordial::feel_pressure(pressed);
        cordial::hold_lru_values_unless_pressed(!policy_of_a_run);
        let files: Vec<(String, String)> = std::iter::once((
            "lib.rs".to_owned(),
            (0..1100)
                .map(|n| format!("mod m{n};\n"))
                .collect::<String>(),
        ))
        .chain((0..1100).map(|n| (format!("m{n}.rs"), "pub fn f() {}\n".to_owned())))
        .collect();
        let borrowed: Vec<(&str, &str)> = files
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str()))
            .collect();
        let (mut db, krate) = crate_of(&borrowed, CfgOptions::default());
        read_id_maps(&db, krate);
        krate.set_cfg_options(&mut db).to(atoms(&["a"]));
        let before = executed.now();
        read_id_maps(&db, krate);
        let made = executed
            .since(&before)
            .get("HirFileId::ast_id_map_")
            .copied()
            .unwrap_or(0);
        cordial::feel_pressure(false);
        cordial::hold_lru_values_unless_pressed(true);
        made
    })
}

#[test]
fn a_write_does_not_drop_the_id_maps_of_a_run_that_is_not_short_of_memory() {
    let _serial = SERIAL.lock().unwrap();
    // The control: with the marks the editor uses, what is over the 1,024 is dropped by the write.
    assert!(
        id_maps_made_again(false, false) > 0,
        "the marks drop id maps when an input is written"
    );
    assert_eq!(
        id_maps_made_again(true, false),
        0,
        "a run keeps them while it has the memory"
    );
}

#[test]
fn a_write_drops_the_id_maps_over_the_marks_of_a_run_that_is_short_of_memory() {
    let _serial = SERIAL.lock().unwrap();
    assert!(
        id_maps_made_again(true, true) > 0,
        "pressure puts the marks back, and the memory is given back"
    );
}
