//! Persisted declaration queries must not use deletable native modules as memo keys.

#[path = "../src/loader/database/declaration.rs"]
#[expect(
    dead_code,
    reason = "Exercise the private persisted declaration boundary"
)]
mod declaration;

#[path = "support/native_restore.rs"]
mod native_restore;

use declaration::{Declaration, function_declaration};
use ra_ap_cfg::CfgOptions;
use ra_ap_hir_def::expr_store::body::Body;
use ra_ap_hir_def::nameres::crate_def_map;
use ra_ap_hir_def::signatures::FunctionSignature;
use ra_ap_hir_def::{DefWithBodyId, FunctionId, HasModule, ModuleDefId};
use ra_ap_hir_expand::intern::Symbol;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{
    AbsPathBuf, Crate, CrateGraphBuilder, CrateOrigin, CrateWorkspaceData, Env, FileChange, FileId,
    FileSet, SourceDatabase, SourceRoot, VfsPath,
};
use ra_ap_ide_db::span::Edition;
use salsa::plumbing::AsId;
use salsa::{Database, Setter};
use std::sync::atomic::{AtomicUsize, Ordering};

const ROOT: FileId = FileId::from_raw(0);
const BEFORE: &str =
    "mod outer { pub mod inner { pub fn gone() {} } } mod spare { pub fn kept() {} }";
const AFTER: &str = "mod outer {} mod spare { pub fn kept() {} }";
static READS: AtomicUsize = AtomicUsize::new(0);

fn fixture(text: &str) -> (RootDatabase, Crate) {
    let mut db = RootDatabase::default();
    let mut graph = CrateGraphBuilder::default();
    let root = graph.add_crate_root(
        ROOT,
        Edition::CURRENT,
        None,
        None,
        CfgOptions::default(),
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
    let mut files = FileSet::default();
    files.insert(ROOT, VfsPath::new_virtual_path("/lib.rs".to_owned()));
    let mut change = FileChange::default();
    change.change_file(ROOT, Some(text.to_owned()));
    change.set_roots(vec![SourceRoot::new_local(files)]);
    change.set_crate_graph(graph);
    let crates = change.apply(&mut db).expect("the fixture loads");
    (db, crates[&root])
}

fn function(db: &RootDatabase, krate: Crate, name: &str) -> FunctionId {
    crate_def_map(db, krate)
        .modules()
        .flat_map(|(_, module)| module.scope.declarations())
        .find_map(|item| match item {
            ModuleDefId::FunctionId(id) if FunctionSignature::of(db, id).name.as_str() == name => {
                Some(id)
            }
            _ => None,
        })
        .expect("the current map declares the fixture function")
}

#[test]
fn removed_nested_modules_can_be_verified_after_restore() {
    removed_nested_modules(false);
}

#[test]
fn removed_nested_modules_can_be_verified_in_parallel_after_restore() {
    removed_nested_modules(true);
}

fn removed_nested_modules(parallel: bool) {
    let (mut db, krate) = fixture(BEFORE);
    let gone = function(&db, krate, "gone");
    let kept = function(&db, krate, "kept");
    let module = gone.loc(&db).container.module(&db);
    assert_eq!(function_declaration(&db, gone), Declaration::Declared);
    assert_eq!(function_declaration(&db, kept), Declaration::Declared);
    let mut db = native_restore::restored(&mut db);
    db.set_file_text(ROOT, BEFORE);
    db.set_file_text(ROOT, AFTER);
    let _ = crate_def_map(&db, krate);
    assert_eq!(
        salsa::Database::existence(&db, module.as_id()),
        salsa::Existence::Deleted
    );
    let stale = <dyn salsa::Database>::unverified_persisted_memos(&db);
    assert!(!stale.is_empty(), "exercise saved memo verification");
    if parallel {
        std::thread::scope(|threads| {
            for part in stale.chunks(stale.len().div_ceil(2)) {
                let db = db.clone();
                threads.spawn(move || {
                    ra_ap_hir::attach_db(&db, || {
                        <dyn salsa::Database>::verify_memos_without_running(&db, part);
                    });
                });
            }
        });
    } else {
        <dyn salsa::Database>::verify_memos_without_running(&db, &stale);
    }
    assert!(!function_declaration(&db, gone).is_declared());
    assert_eq!(function_declaration(&db, kept), Declaration::Declared);
}

#[test]
fn cfg_removed_modules_can_be_verified_after_restore() {
    const TEXT: &str =
        "#[cfg(enabled)] mod outer { pub mod inner { pub fn gone() {} } } pub fn kept() {}";
    let (mut db, krate) = fixture(TEXT);
    let mut enabled = CfgOptions::default();
    enabled.insert_atom(Symbol::intern("enabled"));
    krate.set_cfg_options(&mut db).to(enabled);
    let gone = function(&db, krate, "gone");
    let kept = function(&db, krate, "kept");
    assert_eq!(function_declaration(&db, gone), Declaration::Declared);
    assert_eq!(function_declaration(&db, kept), Declaration::Declared);
    let mut db = native_restore::restored(&mut db);
    db.set_file_text(ROOT, TEXT);
    krate.set_cfg_options(&mut db).to(CfgOptions::default());
    let _ = crate_def_map(&db, krate);
    let stale = <dyn salsa::Database>::unverified_persisted_memos(&db);
    <dyn salsa::Database>::verify_memos_without_running(&db, &stale);
    assert!(!function_declaration(&db, gone).is_declared());
    assert_eq!(function_declaration(&db, kept), Declaration::Declared);
}

#[test]
fn equal_leaf_names_keep_their_distinct_owners() {
    let (mut db, krate) =
        fixture("mod left { mod same { pub fn a() {} } } mod right { mod same { pub fn b() {} } }");
    let a = function(&db, krate, "a");
    let b = function(&db, krate, "b");
    assert_eq!(function_declaration(&db, a), Declaration::Declared);
    assert_eq!(function_declaration(&db, b), Declaration::Declared);
    db.set_file_text(ROOT, "mod left {} mod right { mod same { pub fn b() {} } }");
    let _ = crate_def_map(&db, krate);
    assert!(!function_declaration(&db, a).is_declared());
    // Source edits can change a function's AST identity even when its written body is unchanged.
    let current_b = function(&db, krate, "b");
    assert_eq!(function_declaration(&db, current_b), Declaration::Declared);
    if current_b != b {
        assert!(!function_declaration(&db, b).is_declared());
    }
}

#[salsa::tracked(returns(copy))]
fn observed_declaration(db: &dyn SourceDatabase, function: FunctionId) -> bool {
    READS.fetch_add(1, Ordering::SeqCst);
    function_declaration(db, function).is_declared()
}

#[test]
fn scope_additions_stop_at_the_function_membership_cutoff() {
    let (mut db, krate) = fixture("mod spare { pub fn kept() {} }");
    let kept = function(&db, krate, "kept");
    assert!(observed_declaration(&db, kept));
    let before = READS.load(Ordering::SeqCst);
    db.set_file_text(ROOT, "mod spare { pub fn kept() {} pub fn added() {} }");
    assert!(observed_declaration(&db, kept));
    assert_eq!(READS.load(Ordering::SeqCst), before);
}

#[test]
fn body_local_modules_keep_their_separate_block_boundary() {
    let (mut db, krate) = fixture(
        "mod nested { pub fn global() {} } pub fn outer() { mod nested { pub fn local() {} } }",
    );
    let outer = function(&db, krate, "outer");
    let global = function(&db, krate, "global");
    let (body, _) = Body::with_source_map(&db, DefWithBodyId::FunctionId(outer));
    let block = body
        .blocks(&db)
        .next()
        .expect("the body declares a module")
        .0;
    let local = ra_ap_hir_def::nameres::block_def_map(&db, block.to_db(&db))
        .modules()
        .flat_map(|(_, data)| data.scope.declarations())
        .find_map(|item| match item {
            ModuleDefId::FunctionId(id) => Some(id),
            _ => None,
        })
        .expect("the body-local module declares local");
    assert!(local.loc(&db).container.module(&db).block(&db).is_some());
    assert_eq!(function_declaration(&db, global), Declaration::Declared);
    assert_eq!(
        declaration::block_declaration(&db, block),
        Declaration::Declared
    );
    let before = db.memo_keys(&["module_declares"]);
    assert!(!before.is_empty(), "crate scopes have been queried");
    assert_eq!(function_declaration(&db, local), Declaration::Declared);
    assert_eq!(db.memo_keys(&["module_declares"]), before);
}
