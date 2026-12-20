//! Retained native ids must be resolved against the current load before reading source.

#[path = "../src/loader/database/declaration.rs"]
#[expect(
    dead_code,
    reason = "Exercise the private declaration boundary without a Cargo workspace"
)]
mod declaration;

#[path = "support/native_restore.rs"]
mod native_restore;

use declaration::{Absence, Declaration, block_declaration, function_declaration};
use ra_ap_cfg::CfgOptions;
use ra_ap_hir_def::expr_store::body::Body;
use ra_ap_hir_def::nameres::crate_def_map;
use ra_ap_hir_def::{BlockId, DefWithBodyId, FunctionId, ModuleDefId};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{
    AbsPathBuf, Crate, CrateGraphBuilder, CrateOrigin, CrateWorkspaceData, Env, FileChange, FileId,
    FileSet, SourceDatabase, SourceRoot, VfsPath, set_all_crates_with_durability,
};
use ra_ap_ide_db::span::Edition;
use salsa::Database;
use std::sync::atomic::{AtomicUsize, Ordering};

const TEXT: &str = "pub fn outer() { struct Local; }";
const ROOT: FileId = FileId::from_raw(0);
static READS: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    db: RootDatabase,
    crates: Vec<Crate>,
    function: FunctionId,
    block: BlockId,
}

impl Fixture {
    fn new() -> Self {
        let mut db = RootDatabase::default();
        let mut graph = CrateGraphBuilder::default();
        let mut files = FileSet::default();
        let mut change = FileChange::default();
        let mut roots = Vec::new();
        for (id, text) in [(0, TEXT), (1, "pub fn unrelated() {}")] {
            let file = FileId::from_raw(id);
            files.insert(file, VfsPath::new_virtual_path(format!("/{id}/lib.rs")));
            change.change_file(file, Some(text.to_owned()));
            roots.push(graph.add_crate_root(
                file,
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
            ));
        }
        change.set_roots(vec![SourceRoot::new_local(files)]);
        change.set_crate_graph(graph);
        let added = change.apply(&mut db).expect("the fixture loads");
        let crates: Vec<_> = roots.iter().map(|root| added[root]).collect();
        let function = crate_def_map(&db, crates[0])
            .modules()
            .flat_map(|(_, data)| data.scope.declarations())
            .find_map(|item| match item {
                ModuleDefId::FunctionId(function) => Some(function),
                _ => None,
            })
            .expect("the root declares outer");
        let (body, _) = Body::with_source_map(&db, DefWithBodyId::FunctionId(function));
        let block = body.blocks(&db).next().expect("the body declares Local").0;
        Self {
            db,
            crates,
            function,
            block,
        }
    }

    fn current(&mut self, crates: &[Crate]) {
        set_all_crates_with_durability(
            &mut self.db,
            crates.iter().copied(),
            salsa::Durability::HIGH,
        );
    }

    fn release_syntax(&mut self) {
        self.db.drop_regenerable_values();
    }
}

#[test]
fn an_inactive_retained_owner_never_requests_its_cold_source() {
    let mut fixture = Fixture::new();
    assert_eq!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Declared
    );
    let contents = fixture.db.file_text(ROOT).contents(&fixture.db);
    let dir = tempfile::tempdir().expect("a directory");
    // No setters: the retained body/map and input identity are still unchanged.
    contents.make_cold(dir.path().join("removed.rs"));
    fixture.current(&[]);
    fixture.release_syntax();
    assert_eq!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Absent(Absence::InactiveCrate),
    );
    assert_eq!(
        function_declaration(&fixture.db, fixture.function),
        Declaration::Absent(Absence::InactiveCrate),
    );
    assert!(
        !contents.is_resident(),
        "inactive ownership is decided without reading text"
    );

    // The same retained ids become usable after the owner and matching input are loaded again.
    fixture.db.set_file_text(ROOT, TEXT);
    fixture.current(&fixture.crates.clone());
    assert_eq!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Declared
    );
}

#[test]
fn a_current_cold_source_still_checks_ast_membership() {
    let mut fixture = Fixture::new();
    let contents = fixture.db.file_text(ROOT).contents(&fixture.db);
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("lib.rs");
    std::fs::write(&path, TEXT).expect("the captured text");
    contents.make_cold(path);
    fixture.release_syntax();
    assert!(!contents.is_resident());
    assert_eq!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Declared
    );
    assert!(
        contents.is_resident(),
        "a cold source is readable and must not be omitted"
    );
}

#[test]
fn restored_owners_require_current_membership_and_matching_source_adoption() {
    let mut fixture = Fixture::new();
    assert_eq!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Declared
    );
    fixture.db = native_restore::restored(&mut fixture.db);
    let contents = fixture.db.file_text(ROOT).contents(&fixture.db);
    assert!(
        !contents.is_resident(),
        "restore retains identity without source bytes"
    );
    fixture.current(&[]);
    assert_eq!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Absent(Absence::InactiveCrate),
    );
    assert!(!contents.is_resident());

    let revision = salsa::plumbing::ZalsaDatabase::zalsa(&fixture.db).current_revision();
    fixture.db.set_file_text(ROOT, TEXT);
    assert_eq!(
        salsa::plumbing::ZalsaDatabase::zalsa(&fixture.db).current_revision(),
        revision
    );
    fixture.current(&fixture.crates.clone());
    assert_eq!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Declared
    );
}

#[test]
fn a_retained_block_without_source_is_not_declared_in_a_current_crate() {
    let mut fixture = Fixture::new();
    fixture.db.set_file_text(ROOT, "pub fn outer() {}");
    fixture.release_syntax();
    assert!(matches!(
        block_declaration(&fixture.db, fixture.block),
        Declaration::Absent(Absence::BlockSourceGone | Absence::BlockGone(_)),
    ));
}

#[salsa::tracked(returns(copy))]
fn observed_declaration(db: &dyn SourceDatabase, function: FunctionId) -> bool {
    READS.fetch_add(1, Ordering::SeqCst);
    function_declaration(db, function).is_declared()
}

#[test]
fn unrelated_crate_removal_stops_at_the_membership_cutoff() {
    let mut fixture = Fixture::new();
    assert!(observed_declaration(&fixture.db, fixture.function));
    let before = READS.load(Ordering::SeqCst);
    fixture.current(&[fixture.crates[0]]);
    assert!(observed_declaration(&fixture.db, fixture.function));
    assert_eq!(READS.load(Ordering::SeqCst), before);
    fixture.current(&[]);
    assert!(!observed_declaration(&fixture.db, fixture.function));
    assert_eq!(READS.load(Ordering::SeqCst), before + 1);
}
