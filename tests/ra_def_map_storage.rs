//! Whole definition-map persistence, selective cache release, and borrowed solver inputs.
//!
//! Semantic identities may cross a restore; borrowed maps and solver values may not. Rebuild
//! those values from the current database instead of retaining the old stored wrappers.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ra_ap_cfg::CfgOptions;
use ra_ap_hir_def::expr_store::body::Body;
use ra_ap_hir_def::nameres::{crate_def_map, stable::def_map_fingerprint};
use ra_ap_hir_def::{AdtId, AssocItemId, DefWithBodyId, FunctionId, ModuleDefId};
use ra_ap_hir_expand::intern::Symbol;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{
    AbsPathBuf, Crate, CrateBuilderId, CrateGraphBuilder, CrateName, CrateOrigin,
    CrateWorkspaceData, DependencyBuilder, Env, FileChange, FileId, FileSet, SourceDatabase,
    SourceRoot, VfsPath,
};
use ra_ap_ide_db::span::Edition;
use salsa::plumbing::AsId;
use salsa::{Database, SpillKey, SpillStore};
use tracing_subscriber::layer::SubscriberExt;

static FIXTURE: Mutex<()> = Mutex::new(());
static EXTERNAL_READS: AtomicUsize = AtomicUsize::new(0);

#[salsa::tracked(returns(copy))]
fn external_items(db: &dyn SourceDatabase, krate: Crate) -> usize {
    EXTERNAL_READS.fetch_add(1, Ordering::SeqCst);
    crate_def_map(db, krate)
        .modules()
        .map(|(_, module)| module.scope.declarations().count())
        .sum()
}

#[salsa::tracked(persist, returns(copy))]
fn saved_external_items(db: &dyn SourceDatabase, krate: Crate) -> usize {
    external_items(db, krate)
}

#[salsa::tracked(persist, returns(copy))]
fn native_def_map_fingerprint(db: &dyn SourceDatabase, krate: Crate) -> u64 {
    let fingerprint = def_map_fingerprint(db, krate);
    assert_eq!(fingerprint.volatile, 0, "fixture must have a stable cutoff");
    fingerprint.hash
}

struct Fixture {
    db: RootDatabase,
    graph: CrateGraphBuilder,
    main: CrateBuilderId,
    dependency: CrateBuilderId,
    krate: Crate,
}

impl Fixture {
    fn new() -> Self {
        Self::build("pub mod nested { pub fn original() {} }", 0)
    }

    fn build(main_text: &str, contexts: usize) -> Self {
        Self::build_with_dependency(
            main_text,
            contexts,
            "pub struct Dependency; pub fn shared() {}",
        )
    }

    fn build_with_dependency(main_text: &str, contexts: usize, dependency_text: &str) -> Self {
        let mut db = RootDatabase::default();
        let mut graph = CrateGraphBuilder::default();
        let mut files = FileSet::default();
        let mut change = FileChange::default();
        let mut roots = Vec::new();
        for id in 0..contexts + 2 {
            let text = if id == 1 { dependency_text } else { main_text };
            let mut cfg = CfgOptions::default();
            if id >= 2 {
                cfg.insert_key_value(
                    Symbol::intern("variant"),
                    Symbol::intern(&(id - 2).to_string()),
                );
            }
            let id = u32::try_from(id).unwrap();
            let file = FileId::from_raw(id);
            files.insert(file, VfsPath::new_virtual_path(format!("/{id}/lib.rs")));
            change.change_file(file, Some(text.to_owned()));
            roots.push(graph.add_crate_root(
                file,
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
            ));
        }
        change.set_roots(vec![SourceRoot::new_local(files)]);
        change.set_crate_graph(graph.clone());
        let crates = change.apply(&mut db).unwrap();
        let krate = crates[&roots[0]];

        Self {
            db,
            graph,
            main: roots[0],
            dependency: roots[1],
            krate,
        }
    }

    /// One crate of `count` files besides its root, each a module with a function.
    fn many_files(count: usize) -> Self {
        let mut db = RootDatabase::default();
        let mut graph = CrateGraphBuilder::default();
        let mut files = FileSet::default();
        let mut change = FileChange::default();
        let root = FileId::from_raw(0);
        files.insert(root, VfsPath::new_virtual_path("/0/lib.rs".to_owned()));
        change.change_file(
            root,
            Some(
                (0..count)
                    .map(|file| format!("pub mod m{file};\n"))
                    .collect(),
            ),
        );
        for file in 0..count {
            let id = FileId::from_raw(u32::try_from(file + 1).unwrap());
            files.insert(id, VfsPath::new_virtual_path(format!("/0/m{file}.rs")));
            change.change_file(id, Some(format!("pub fn f{file}() {{}}\n")));
        }
        let main = graph.add_crate_root(
            root,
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
        change.set_roots(vec![SourceRoot::new_local(files)]);
        change.set_crate_graph(graph.clone());
        let crates = change.apply(&mut db).unwrap();
        let krate = crates[&main];
        Self {
            db,
            graph,
            main,
            dependency: main,
            krate,
        }
    }

    /// The text of the file `raw` is what `text` says.
    fn edit_file(&mut self, raw: u32, text: &str) {
        let mut change = FileChange::default();
        change.change_file(FileId::from_raw(raw), Some(text.to_owned()));
        change.apply(&mut self.db);
    }

    fn restore(&mut self) {
        let files = self.db.files().dump();
        let texts: Vec<_> = files
            .texts()
            .map(|(file, _)| (file, self.db.file_text(file).text(&self.db)))
            .collect();
        let crates = self.db.crates_map().dump();
        let saved = rmp_serde::to_vec(&<dyn Database>::as_serialize(&mut self.db)).unwrap();
        let mut restored = RootDatabase::empty();
        let scratch = RootDatabase::default();
        ra_ap_hir::attach_db(&scratch, || {
            <dyn Database>::deserialize(
                &mut restored,
                &mut rmp_serde::Deserializer::new(saved.as_slice()),
            )
            .unwrap();
        });
        restored.files().restore(files);
        restored.crates_map().restore(crates);
        // Saved file inputs contain length and hash; the host supplies matching text again.
        let revision = salsa::plumbing::current_revision(&restored);
        for (file, text) in texts {
            restored.set_file_text(file, &text);
        }
        assert_eq!(salsa::plumbing::current_revision(&restored), revision);
        // Match session restoration: verification may reach RA queries before a direct call.
        let source: &dyn SourceDatabase = &restored;
        let _ = SourceDatabase::zalsa_register_downcaster(source);
        <dyn Database>::init_view_casters(&restored);
        self.db = restored;
    }

    fn add_dependency(&mut self) {
        let crates: Vec<_> = self
            .graph
            .iter()
            .filter(|id| *id != self.dependency)
            .collect();
        for krate in crates {
            self.graph
                .add_dep(
                    krate,
                    DependencyBuilder::new(CrateName::new("unused").unwrap(), self.dependency),
                )
                .unwrap();
        }
        let crates = self.graph.clone().set_in_db(&mut self.db);
        assert_eq!(crates[&self.main], self.krate);
    }

    fn edit(&mut self, text: &str) {
        let mut change = FileChange::default();
        change.change_file(FileId::from_raw(0), Some(text.to_owned()));
        change.apply(&mut self.db);
    }

    fn modules(&self) -> Vec<ra_ap_hir_def::ModuleId> {
        crate_def_map(&self.db, self.krate)
            .modules()
            .map(|(id, _)| id)
            .collect()
    }
}

#[derive(Default)]
struct Store(Mutex<HashMap<SpillKey, Vec<u8>>>);

impl SpillStore for Store {
    fn put(&self, key: SpillKey, bytes: &[u8]) {
        self.0.lock().unwrap().insert(key, bytes.to_vec());
    }

    fn get(&self, key: SpillKey) -> Option<Vec<u8>> {
        self.0.lock().unwrap().get(&key).cloned()
    }
}

struct ResetStore;

impl Drop for ResetStore {
    fn drop(&mut self) {
        salsa::set_spill_store(None);
    }
}

fn declared_functions(db: &RootDatabase, krate: Crate) -> Vec<FunctionId> {
    let mut functions: Vec<_> = crate_def_map(db, krate)
        .modules()
        .flat_map(|(_, module)| module.scope.declarations())
        .filter_map(|def| match def {
            ModuleDefId::FunctionId(id) => Some(id),
            _ => None,
        })
        .collect();
    functions.sort_unstable_by_key(|id| id.as_id().as_bits());
    functions
}

fn enable_fixture_target(db: &mut RootDatabase, krate: Crate) {
    use ra_ap_ide_db::base_db::target::{Arch, TargetData};
    use salsa::Setter;
    krate
        .set_workspace_data(db)
        .to(triomphe::Arc::new(CrateWorkspaceData {
            target: Ok(TargetData {
                data_layout: "e-p:64:64-i64:64-n8:16:32:64-S128".into(),
                arch: Arch::Other,
            }),
            toolchain: None,
        }));
}

#[test]
fn restored_cutoffs_reuse_body_edits_and_invalidate_public_edits() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::new();
    assert!(<dyn Database>::register_cutoff(
        &fixture.db,
        "crate_local_def_map",
        "native_def_map_fingerprint"
    ));
    let items = saved_external_items(&fixture.db, fixture.krate);
    let fingerprint = native_def_map_fingerprint(&fixture.db, fixture.krate);
    let modules = fixture.modules();
    fixture.restore();
    assert!(<dyn Database>::register_cutoff(
        &fixture.db,
        "crate_local_def_map",
        "native_def_map_fingerprint"
    ));
    assert_eq!(
        native_def_map_fingerprint(&fixture.db, fixture.krate),
        fingerprint
    );
    let before = EXTERNAL_READS.load(Ordering::SeqCst);
    fixture.edit("pub mod nested { pub fn original() { let _value = 3; } }");
    assert_eq!(saved_external_items(&fixture.db, fixture.krate), items);
    assert_eq!(EXTERNAL_READS.load(Ordering::SeqCst), before);
    assert_eq!(
        native_def_map_fingerprint(&fixture.db, fixture.krate),
        fingerprint
    );
    assert_eq!(
        fixture.modules(),
        modules,
        "collection preserves restored module identities"
    );

    fixture.edit("pub mod nested { pub fn original() {} pub fn added() {} }");
    assert_eq!(saved_external_items(&fixture.db, fixture.krate), items + 1);
    assert_eq!(EXTERNAL_READS.load(Ordering::SeqCst), before + 1);
    assert_ne!(
        native_def_map_fingerprint(&fixture.db, fixture.krate),
        fingerprint
    );
    assert_eq!(fixture.modules(), modules);
}

/// A chain of `depth` macros, each expanding to a call of the one before, whose innermost makes a function: the text of a crate that has it.
fn nested_macros(depth: usize) -> String {
    let mut text = String::from("macro_rules! m0 { () => { pub fn made() {} }; }\n");
    for level in 1..=depth {
        text.push_str(&format!(
            "macro_rules! m{level} {{ () => {{ m{}!(); }}; }}\n",
            level - 1
        ));
    }
    text.push_str(&format!("m{depth}!();\n"));
    text
}

/// What a map says of a chain of nested macro expansions is said once for each call and not once for each way to reach it: a call is reached from the file of what it made, from the
/// hygiene context of each and from the calls made in it, so that a chain took twice as long for each level (a crate of amenable's size never finished its first save).
#[test]
fn the_fingerprint_of_a_chain_of_nested_expansions_takes_the_time_of_the_chain_and_not_of_its_ways()
{
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let chain = Fixture::build(&nested_macros(17), 0);
    let started = std::time::Instant::now();
    let said = def_map_fingerprint(&chain.db, chain.krate);
    let took = started.elapsed();
    assert!(
        took < std::time::Duration::from_millis(400),
        "a chain of 17 expansions took {took:?}: the time doubles for each level"
    );
    assert_eq!(
        said.volatile, 0,
        "what the chain says is the same in every process"
    );
    // Saying each call once says what it is: a chain that differs in its innermost macro says something else.
    let other = Fixture::build(
        &nested_macros(17).replace("pub fn made() {}", "pub fn other() {}"),
        0,
    );
    assert_ne!(
        said.hash,
        def_map_fingerprint(&other.db, other.krate).hash,
        "not vacuous: what the innermost macro makes is in what the map says"
    );
    // And the same chain says the same.
    let again = Fixture::build(&nested_macros(17), 0);
    assert_eq!(said.hash, def_map_fingerprint(&again.db, again.krate).hash);
}

#[derive(Clone, Default)]
struct Executions(Arc<Mutex<HashMap<&'static str, usize>>>);

impl Executions {
    fn count(&self, query: &str) -> usize {
        self.0.lock().unwrap().get(query).copied().unwrap_or(0)
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Executions {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        *self
            .0
            .lock()
            .unwrap()
            .entry(attrs.metadata().name())
            .or_default() += 1;
    }
}

fn resident_map_creators(db: &mut RootDatabase) -> u64 {
    let mut held = 0;
    db.values_in_memory(false, true, &["crate_local_def_map"], &mut |_, count| {
        held += count
    });
    held
}

#[test]
fn map_creator_memos_spill_and_reenter_without_collection() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let executions = Executions::default();
    tracing::subscriber::with_default(
        tracing_subscriber::registry().with(executions.clone()),
        || {
            let mut fixture = Fixture::new();
            let modules = fixture.modules();
            let fingerprint = def_map_fingerprint(&fixture.db, fixture.krate);
            assert_eq!(resident_map_creators(&mut fixture.db), 1);
            let collected = executions.count("crate_def_map_query");
            assert_eq!(collected, 1);
            for _ in 0..2 {
                fixture.db.drop_regenerable_values();
                let report = fixture.db.spill_persisted();
                assert!(report.written + report.dropped_again > 0);
                assert_eq!(resident_map_creators(&mut fixture.db), 0);
                assert_eq!(fixture.modules(), modules);
                assert_eq!(def_map_fingerprint(&fixture.db, fixture.krate), fingerprint);
                assert_eq!(
                    executions.count("crate_def_map_query"),
                    collected,
                    "decode instead of collecting again"
                );
            }
        },
    );
}

#[test]
fn restored_map_creator_decodes_only_when_read() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::new();
    let items = saved_external_items(&fixture.db, fixture.krate);
    let modules = fixture.modules();
    fixture.restore();
    assert_eq!(resident_map_creators(&mut fixture.db), 0);
    assert_eq!(saved_external_items(&fixture.db, fixture.krate), items);
    assert_eq!(
        resident_map_creators(&mut fixture.db),
        0,
        "a saved downstream result needs no decoded map-creator memo"
    );
    assert_eq!(fixture.modules(), modules);
    assert_eq!(
        resident_map_creators(&mut fixture.db),
        1,
        "a direct map read is the positive control"
    );
}

#[test]
fn spilling_one_crate_preserves_the_dependency_map() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    for restored in [false, true] {
        let mut fixture = Fixture::new();
        fixture.add_dependency();
        let dependency = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
        let modules = fixture.modules();
        let dependency_modules: Vec<_> = crate_def_map(&fixture.db, dependency)
            .modules()
            .map(|(id, _)| id)
            .collect();
        if restored {
            fixture.restore();
            fixture.modules();
            crate_def_map(&fixture.db, dependency);
        }
        assert_eq!(resident_map_creators(&mut fixture.db), 2);
        let inputs = fixture.db.tracked_output_keys(&[fixture.krate.as_id()]);
        assert!(!inputs.contains(&dependency.as_id()));
        let report = fixture.db.spill_persisted_for_inputs(&inputs);
        assert!(report.written + report.dropped_again > 0);
        assert_eq!(resident_map_creators(&mut fixture.db), 1);
        assert_eq!(
            crate_def_map(&fixture.db, dependency)
                .modules()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            dependency_modules
        );
        assert_eq!(
            resident_map_creators(&mut fixture.db),
            1,
            "the dependency was already resident"
        );
        assert_eq!(fixture.modules(), modules);
        assert_eq!(resident_map_creators(&mut fixture.db), 2);
    }
}

#[test]
fn restored_module_identity_is_stable_and_new_declarations_are_visible() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::new();
    let saved = fixture.modules();
    fixture.restore();
    assert_eq!(fixture.modules(), saved);
    fixture.edit("pub mod nested { pub fn original() {} } pub mod extra {}");
    let changed = fixture.modules();
    assert_eq!(changed.len(), saved.len() + 1);
    assert!(saved.iter().all(|id| changed.contains(id)));
}

#[test]
fn one_file_edit_after_restore_lowers_only_that_files_item_tree() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for files in [4, 16] {
        let mut fixture = Fixture::many_files(files);
        assert_eq!(fixture.modules().len(), files + 1);
        fixture.restore();
        fixture.edit_file(1, "pub fn edited() {}\n");
        let executions = Executions::default();
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(executions.clone()),
            || {
                assert_eq!(fixture.modules().len(), files + 1);
            },
        );
        assert_eq!(
            executions.count("file_item_tree_query"),
            1,
            "{files} unchanged files must not be lowered"
        );
        let names = function_names(&fixture.db, fixture.krate);
        assert!(names.contains(&"edited".to_owned()));
        assert!(!names.contains(&"f0".to_owned()));
    }
}

fn function_names(db: &RootDatabase, krate: Crate) -> Vec<String> {
    let mut names: Vec<_> = declared_functions(db, krate)
        .into_iter()
        .map(|id| {
            ra_ap_hir_def::signatures::FunctionSignature::of(db, id)
                .name
                .as_str()
                .to_owned()
        })
        .collect();
    names.sort();
    names
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, salsa::SalsaValue)]
struct Payload {
    bytes: Vec<u8>,
    #[serde(skip)]
    alive: Arc<()>,
}

#[salsa::tracked(persist, returns(ref))]
fn item_payload(_db: &dyn SourceDatabase, function: FunctionId) -> Payload {
    Payload {
        bytes: vec![function.as_id().as_bits() as u8; 4096],
        alive: Arc::default(),
    }
}

#[test]
fn explicit_input_release_drops_only_selected_item_payloads() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for restored in [false, true] {
        let mut fixture = Fixture::build("pub fn first() {} pub fn second() {}", 0);
        let functions = declared_functions(&fixture.db, fixture.krate);
        for &function in &functions {
            item_payload(&fixture.db, function);
        }
        if restored {
            fixture.restore();
        }
        let first = Arc::downgrade(&item_payload(&fixture.db, functions[0]).alive);
        let second = Arc::downgrade(&item_payload(&fixture.db, functions[1]).alive);
        let expected = item_payload(&fixture.db, functions[0]).bytes.clone();
        let released = fixture.db.forget_memos_for_inputs(&[functions[0].as_id()]);
        assert!(released > 0);
        assert!(first.upgrade().is_none());
        assert!(second.upgrade().is_some());
        assert_eq!(item_payload(&fixture.db, functions[0]).bytes, expected);
    }
}

/// Collect semantic names, including associated items and declarations in block maps.
/// No old key is dereferenced after an edit; every traversal starts from current declarations.
fn declaration_snapshot(db: &RootDatabase, krate: Crate) -> Vec<String> {
    let mut names = Vec::new();
    let mut bodies = Vec::<DefWithBodyId>::new();
    fn collect(
        db: &RootDatabase,
        map: &ra_ap_hir_def::nameres::DefMap,
        names: &mut Vec<String>,
        bodies: &mut Vec<DefWithBodyId>,
    ) {
        for (_, module) in map.modules() {
            for def in module.scope.declarations() {
                match def {
                    ModuleDefId::FunctionId(id) => {
                        names.push(format!(
                            "fn {}",
                            ra_ap_hir_def::signatures::FunctionSignature::of(db, id)
                                .name
                                .as_str()
                        ));
                        bodies.push(id.into());
                    }
                    ModuleDefId::ConstId(id) => bodies.push(id.into()),
                    ModuleDefId::AdtId(AdtId::EnumId(id)) => {
                        for (name, (variant, _)) in &id.enum_variants(db).variants {
                            names.push(format!("variant {}", name.as_str()));
                            ra_ap_hir_def::signatures::VariantFields::with_source_map(
                                db,
                                (*variant).into(),
                            );
                            bodies.push((*variant).into());
                        }
                    }
                    ModuleDefId::TraitId(id) => {
                        for (name, item) in &id.trait_items(db).items {
                            names.push(format!("trait item {}", name.as_str()));
                            if let AssocItemId::FunctionId(id) = item {
                                bodies.push((*id).into());
                            }
                        }
                    }
                    _ => {}
                }
            }
            for implementation in module.scope.impls() {
                for (name, item) in &implementation.impl_items(db).items {
                    names.push(format!("impl item {}", name.as_str()));
                    if let AssocItemId::FunctionId(id) = item {
                        bodies.push((*id).into());
                    }
                }
            }
        }
    }
    collect(db, crate_def_map(db, krate), &mut names, &mut bodies);
    let mut seen = std::collections::HashSet::new();
    let mut next = 0;
    while next < bodies.len() {
        let id = bodies[next];
        next += 1;
        if !seen.insert(id) {
            continue;
        }
        let body = &Body::with_source_map(db, id).0;
        for (_, map) in body.blocks(db) {
            collect(db, map, &mut names, &mut bodies);
        }
    }
    names.sort();
    names
}

#[test]
fn restored_and_edited_declarations_match_a_fresh_database() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (before, after, removed, added) in [
        (
            "pub enum E { Old = 1, #[cfg(missing)] Hidden }",
            "pub enum E { New = 2 }",
            "variant Old",
            "variant New",
        ),
        (
            "pub trait T { fn old() {} } pub struct S; impl S { pub fn old() {} }",
            "pub trait T { fn new() {} } pub struct S; impl S { pub fn new() {} }",
            "impl item old",
            "trait item new",
        ),
        (
            "macro_rules! make { () => { pub fn old() {} } } make!();",
            "macro_rules! make { () => { pub fn new() {} } } make!();",
            "fn old",
            "fn new",
        ),
        (
            "macro make() { pub fn old() {} } make!();",
            "macro make() { pub fn new() {} } make!();",
            "fn old",
            "fn new",
        ),
        (
            "pub fn outer() { fn old() { fn deepest() {} } old(); }",
            "pub fn outer() { fn new() { fn deepest() {} } new(); }",
            "fn old",
            "fn new",
        ),
    ] {
        let mut fixture = Fixture::build(before, 0);
        let original = declaration_snapshot(&fixture.db, fixture.krate);
        assert!(original.contains(&removed.to_owned()), "{original:?}");
        fixture.restore();
        assert_eq!(declaration_snapshot(&fixture.db, fixture.krate), original);
        fixture.edit(after);
        let actual = declaration_snapshot(&fixture.db, fixture.krate);
        let fresh = Fixture::build(after, 0);
        assert_eq!(actual, declaration_snapshot(&fresh.db, fresh.krate));
        assert!(actual.contains(&added.to_owned()), "{actual:?}");
        assert!(!actual.contains(&removed.to_owned()), "{actual:?}");
    }
}

fn fixture_adt(db: &RootDatabase, krate: Crate) -> ra_ap_hir_ty::next_solver::Ty<'_> {
    use ra_ap_hir_ty::next_solver::{DbInterner, GenericArgs, Ty};
    let adt = crate_def_map(db, krate)
        .modules()
        .flat_map(|(_, module)| module.scope.declarations())
        .find_map(|def| {
            if let ModuleDefId::AdtId(id) = def {
                Some(id)
            } else {
                None
            }
        })
        .unwrap();
    Ty::new_adt(DbInterner::new_with(db, krate), adt, GenericArgs::empty())
}

/// Only the owned rendering escapes the query phase, never a solver handle tied to `db`.
fn instantiated_mir(
    db: &RootDatabase,
    function: FunctionId,
    type_crate: Crate,
    environment_crate: Crate,
) -> String {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{GenericArg, GenericArgs, ParamEnv};
    ra_ap_hir::attach_db(db, || {
        let ty = fixture_adt(db, type_crate);
        let args = GenericArgs::new_from_slice(
            salsa::Uncollected::of_database(db),
            &[GenericArg::from(ty)],
        );
        let environment = ra_ap_hir_ty::ParamEnvAndCrate {
            param_env: ParamEnv::empty(),
            krate: environment_crate,
        };
        let mir = db
            .monomorphized_mir_body(function.into(), args, environment)
            .unwrap();
        format!("{mir:?}")
    })
}

#[test]
fn generic_mir_with_local_types_survives_restore_spill_and_collection() {
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let mut fixture = Fixture::build_with_dependency(
        "pub struct Local;",
        0,
        "pub fn identity<T>(value: T) -> T { value }",
    );
    fixture.add_dependency();
    let dependency = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let function = declared_functions(&fixture.db, dependency)[0];
    let expected = instantiated_mir(&fixture.db, function, fixture.krate, dependency);
    fixture.restore();
    assert_eq!(
        instantiated_mir(&fixture.db, function, fixture.krate, dependency),
        expected
    );
    fixture.db.drop_regenerable_values();
    fixture.db.spill_persisted();
    ra_ap_hir_ty::next_solver::collect_ty_garbage(&mut fixture.db.exclusive());
    assert_eq!(
        instantiated_mir(&fixture.db, function, fixture.krate, dependency),
        expected
    );
    fixture.edit("pub struct Local; // body-independent edit\n");
    assert_eq!(
        instantiated_mir(&fixture.db, function, fixture.krate, dependency),
        expected
    );
}

#[test]
fn borrowed_trait_environment_and_substitution_rebuild_after_restore() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{GenericArg, GenericArgs};
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::build_with_dependency(
        "pub trait LocalTrait {} impl LocalTrait for unused::Shared {} pub fn bounds() where unused::Shared: LocalTrait {}",
        0,
        "pub struct Shared; pub fn identity<T>(value: T) -> T { value }",
    );
    fixture.add_dependency();
    let dependency = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    for round in 0..2 {
        if round == 1 {
            fixture.restore();
        }
        ra_ap_hir::attach_db(&fixture.db, || {
            let function = declared_functions(&fixture.db, dependency)[0];
            let bounds = declared_functions(&fixture.db, fixture.krate)[0];
            let environment = ra_ap_hir_ty::ParamEnvAndCrate {
                param_env: fixture.db.trait_environment(bounds.into()),
                krate: dependency,
            };
            assert!(!environment.param_env.clauses().is_empty());
            let ty = fixture_adt(&fixture.db, dependency);
            let args = GenericArgs::new_from_slice(
                salsa::Uncollected::of_database(&fixture.db),
                &[GenericArg::from(ty)],
            );
            assert!(
                fixture
                    .db
                    .monomorphized_mir_body(function.into(), args, environment)
                    .is_ok()
            );
        });
    }
}

#[test]
fn constant_and_anonymous_constant_results_survive_collection_and_restore() {
    use ra_ap_hir_ty::db::{AnonConstId, HirDatabase};
    use ra_ap_hir_ty::next_solver::GenericArgs;
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::build(
        "pub const VALUE: u8 = 7; pub fn array(value: [u8; { let n = 3; n }]) {}",
        0,
    );
    enable_fixture_target(&mut fixture.db, fixture.krate);
    let evaluate = |fixture: &Fixture| {
        ra_ap_hir::attach_db(&fixture.db, || {
            let constant = crate_def_map(&fixture.db, fixture.krate)
                .modules()
                .flat_map(|(_, module)| module.scope.declarations())
                .find_map(|id| {
                    if let ModuleDefId::ConstId(id) = id {
                        Some(id)
                    } else {
                        None
                    }
                })
                .unwrap();
            let value = fixture
                .db
                .const_eval(constant, GenericArgs::empty(), None)
                .unwrap()
                .memory
                .to_vec();
            let function = declared_functions(&fixture.db, fixture.krate)[0];
            let anon = AnonConstId::all_from_signature(&fixture.db, function.into())
                .next()
                .unwrap();
            let length = fixture
                .db
                .anon_const_eval(anon, GenericArgs::empty(), None)
                .unwrap()
                .memory
                .to_vec();
            (value, length)
        })
    };
    let expected = evaluate(&fixture);
    assert_eq!(expected.0, vec![7]);
    assert_eq!(expected.1, 3u64.to_le_bytes());
    ra_ap_hir_ty::next_solver::collect_ty_garbage(&mut fixture.db.exclusive());
    assert_eq!(evaluate(&fixture), expected);
    fixture.restore();
    assert_eq!(evaluate(&fixture), expected);
}

#[test]
fn closure_mir_rebuilds_borrowed_arguments_after_collection_and_restore() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{GenericArg, GenericArgs, ParamEnv};
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::build_with_dependency(
        "pub struct Local;",
        0,
        "pub fn make<T>() { let value = || {}; }",
    );
    fixture.add_dependency();
    let dependency = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let render = |fixture: &Fixture| {
        ra_ap_hir::attach_db(&fixture.db, || {
            let function = declared_functions(&fixture.db, dependency)[0];
            let closure = fixture.db.mir_body(function.into()).unwrap().closures[0];
            let ty = fixture_adt(&fixture.db, fixture.krate);
            let args = GenericArgs::new_from_slice(
                salsa::Uncollected::of_database(&fixture.db),
                &[GenericArg::from(ty)],
            );
            let env = ra_ap_hir_ty::ParamEnvAndCrate {
                param_env: ParamEnv::empty(),
                krate: dependency,
            };
            let mir = fixture
                .db
                .monomorphized_mir_body_for_closure(closure, args, env)
                .unwrap();
            format!("{mir:?}")
        })
    };
    let expected = render(&fixture);
    let collected = ra_ap_hir_ty::next_solver::collect_ty_garbage(&mut fixture.db.exclusive());
    assert!(collected.collected);
    assert!(
        collected.traced > 0,
        "collection must encounter live solver values"
    );
    assert_eq!(render(&fixture), expected);
    fixture.restore();
    assert_eq!(render(&fixture), expected);
}

#[test]
fn borrowed_layout_inputs_and_early_mir_errors_survive_restore() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{DbInterner, GenericArgs, ParamEnv};
    use rustc_type_ir::inherent::GenericArgs as _;
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::build(
        "pub struct Local; pub fn missing<'a, T: 'a, const N: usize>(value: &'a T);",
        0,
    );
    for round in 0..2 {
        if round == 1 {
            fixture.restore();
        }
        ra_ap_hir::attach_db(&fixture.db, || {
            let interner = DbInterner::new_with(&fixture.db, fixture.krate);
            let function = declared_functions(&fixture.db, fixture.krate)[0];
            let arguments = GenericArgs::identity_for_item(interner, function.into());
            assert_eq!(
                arguments.len(),
                3,
                "region, type and const parameters are represented"
            );
            let env = ra_ap_hir_ty::ParamEnvAndCrate {
                param_env: ParamEnv::empty(),
                krate: fixture.krate,
            };
            assert!(
                fixture
                    .db
                    .monomorphized_mir_body(function.into(), arguments, env)
                    .is_err()
            );
            let ty = fixture_adt(&fixture.db, fixture.krate);
            assert!(
                fixture.db.layout_of_ty(ty, env).is_err(),
                "the fixture intentionally has no target layout"
            );
        });
    }
}

#[test]
fn associated_type_shorthand_rebuilds_after_collection_and_restore() {
    use ra_ap_hir_ty::db::HirDatabase;
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = Fixture::build(
        "pub trait Source { type Output; } pub fn project<T: Source>(value: T::Output) {}",
        0,
    );
    let signature = |fixture: &Fixture| {
        ra_ap_hir::attach_db(&fixture.db, || {
            let function = declared_functions(&fixture.db, fixture.krate)[0];
            let signature = fixture.db.fn_sig_for_fn_with_diagnostics(function);
            assert!(
                signature.diagnostics().is_empty(),
                "the associated type resolves"
            );
            format!("{signature:?}")
        })
    };
    let expected = signature(&fixture);
    assert!(ra_ap_hir_ty::next_solver::collect_ty_garbage(&mut fixture.db.exclusive()).collected);
    assert_eq!(signature(&fixture), expected);
    fixture.restore();
    assert_eq!(signature(&fixture), expected);
}

#[test]
fn specialization_queries_preserve_impl_identity_after_restore() {
    use ra_ap_hir_ty::next_solver::DbInterner;
    use rustc_type_ir::Interner;
    let _fixture = FIXTURE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = "#![feature(min_specialization)] pub trait Trait {} pub struct Local; impl Trait for Local {}";
    let mut fixture = Fixture::build_with_dependency(text, 0, text);
    let dependency = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    for round in 0..2 {
        if round == 1 {
            fixture.restore();
        }
        ra_ap_hir::attach_db(&fixture.db, || {
            let implementation = |krate| {
                crate_def_map(&fixture.db, krate)
                    .modules()
                    .flat_map(|(_, module)| module.scope.impls())
                    .next()
                    .unwrap()
            };
            let local = implementation(fixture.krate);
            let shared = implementation(dependency);
            let interner = DbInterner::for_definition(&fixture.db, local);
            assert!(interner.impl_specializes(local.into(), local.into()));
            assert!(interner.impl_specializes(shared.into(), shared.into()));
            assert!(!interner.impl_specializes(local.into(), shared.into()));
        });
    }
}
