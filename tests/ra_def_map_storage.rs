//! Exercise the actual RA map owner, projections, identities and saved cutoffs on tiny crates.
//! Memo counts describe storage paths, not retained bytes or process RSS.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use ra_ap_cfg::CfgOptions;
use ra_ap_hir_def::expr_store::body::Body;
use ra_ap_hir_def::item_tree::{BlockItemTreeKey, FileItemTreeKey, file_item_tree};
use ra_ap_hir_def::nameres::{
    ModuleOrigin, block_def_map, crate_declared_query_keys, crate_def_map,
    stable::def_map_fingerprint,
};
use ra_ap_hir_def::resolver::HasResolver;
use ra_ap_hir_def::signatures::VariantFields;
use ra_ap_hir_def::{
    AdtId, AssocItemId, BlockId, DefWithBodyId, EnumVariantId, FunctionId, MacroId, ModuleDefId,
};
use ra_ap_hir_expand::HirFileId;
use ra_ap_hir_expand::intern::Symbol;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{
    AbsPathBuf, Crate, CrateBuilderId, CrateGraphBuilder, CrateName, CrateOrigin,
    CrateWorkspaceData, DependencyBuilder, Env, FileChange, FileId, FileSet, SourceDatabase,
    SourceRoot, VfsPath,
};
use ra_ap_ide_db::span::Edition;
use rustc_type_ir::inherent::{GenericArgs as _, IntoKind};
use salsa::plumbing::AsId;
use salsa::{Database, SpillKey, SpillStore};
use tracing_subscriber::layer::SubscriberExt;

static FIXTURE: Mutex<()> = Mutex::new(());
static EXTERNAL_READS: AtomicUsize = AtomicUsize::new(0);

#[salsa::tracked(returns(copy))]
fn external_items(db: &dyn SourceDatabase, krate: Crate) -> usize {
    EXTERNAL_READS.fetch_add(1, Ordering::SeqCst);
    crate_def_map(db, krate)
        .modules(db)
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

/// Use RA's real tracked module key with an immutable-field-only payload query.
#[salsa::tracked(persist, returns(ref))]
fn native_module_payload(
    db: &dyn SourceDatabase,
    module: ra_ap_hir_def::ModuleIdLt<'_>,
) -> Vec<u8> {
    vec![u8::from(module.containing_module_inside_def_map(db).is_some()); 4096]
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, salsa::SalsaValue)]
struct ItemPayload {
    bytes: Vec<u8>,
    #[serde(skip)]
    alive: Arc<()>,
}

/// An interned location key can own a payload without reading any input fields.
#[salsa::tracked(persist, returns(ref))]
fn native_item_payload(_db: &dyn SourceDatabase, function: FunctionId) -> ItemPayload {
    ItemPayload {
        bytes: vec![function.as_id().as_bits() as u8; 4096],
        alive: Arc::default(),
    }
}

/// Witness release for payloads keyed directly by a local macro's interned identity.
#[salsa::tracked(persist, returns(ref))]
fn native_macro_payload(_db: &dyn SourceDatabase, mac: MacroId) -> ItemPayload {
    ItemPayload {
        bytes: vec![mac.as_id().as_bits() as u8; 4096],
        alive: Arc::default(),
    }
}

struct Fixture {
    db: RootDatabase,
    graph: CrateGraphBuilder,
    main: CrateBuilderId,
    dependency: CrateBuilderId,
    krate: Crate,
    contexts: Vec<Crate>,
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
                false,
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
        let contexts = roots[2..].iter().map(|id| crates[id]).collect();
        Self {
            db,
            graph,
            main: roots[0],
            dependency: roots[1],
            krate,
            contexts,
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
        change.change_file(root, Some((0..count).map(|file| format!("pub mod m{file};\n")).collect()));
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
            CrateOrigin::Local { repo: None, name: None },
            Vec::new(),
            false,
            triomphe::Arc::new(AbsPathBuf::assert("/".into())),
            triomphe::Arc::new(CrateWorkspaceData { target: Err("fixture has no target".into()), toolchain: None }),
        );
        change.set_roots(vec![SourceRoot::new_local(files)]);
        change.set_crate_graph(graph.clone());
        let crates = change.apply(&mut db).unwrap();
        let krate = crates[&main];
        Self { db, graph, main, dependency: main, krate, contexts: Vec::new() }
    }

    /// The text of the file `raw` is what `text` says.
    fn edit_file(&mut self, raw: u32, text: &str) {
        let mut change = FileChange::default();
        change.change_file(FileId::from_raw(raw), Some(text.to_owned()));
        change.apply(&mut self.db);
    }

    /// What a session does when it takes up a state: the cells' modules and the record are taken before anything is written.
    fn restore_as_a_session_does(&mut self) {
        // What a session does before it saves: what each map was made from is made, so that the state holds it.
        ra_ap_hir_def::nameres::prime_crate_records(&self.db, &ra_ap_ide_db::base_db::all_crates(&self.db));
        self.restore();
        ra_ap_hir_def::nameres::seed_previous_maps_from_cells(&mut self.db);
    }

    fn restore(&mut self) {
        let files = self.db.files().dump();
        let crates = self.db.crates_map().dump();
        let saved = rmp_serde::to_vec(&<dyn Database>::as_serialize(&mut self.db)).unwrap();
        let mut restored = RootDatabase::empty();
        <dyn Database>::deserialize(
            &mut restored,
            &mut rmp_serde::Deserializer::new(saved.as_slice()),
        )
        .unwrap();
        restored.files().restore(files);
        restored.crates_map().restore(crates);
        // Match session restoration: verification may reach RA queries before a direct call.
        let source: &dyn SourceDatabase = &restored;
        let _ = SourceDatabase::zalsa_register_downcaster(source);
        <dyn Database>::init_view_casters(&restored);
        ra_ap_hir_ty::query_ownership::register(&mut restored);
        let roots: Vec<_> = self.contexts.iter().map(AsId::as_id).collect();
        salsa::activate_owner_roots(&mut restored, &roots);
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
            .modules(&self.db)
            .map(|(id, _)| id)
            .collect()
    }

    fn dependencies(&self) -> usize {
        crate_def_map(&self.db, self.krate)
            .crate_root(&self.db)
            .resolver(&self.db)
            .extern_crates_in_scope(&self.db)
            .count()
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

#[derive(Clone, Default)]
struct MapExecutions(Arc<AtomicUsize>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for MapExecutions {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if attrs.metadata().name() == "crate_def_map_query" {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn declared_functions(db: &RootDatabase, krate: Crate) -> Vec<FunctionId> {
    let mut functions: Vec<_> = crate_def_map(db, krate)
        .modules(db)
        .flat_map(|(_, module)| module.scope.declarations())
        .filter_map(|def| match def {
            ModuleDefId::FunctionId(id) => Some(id),
            _ => None,
        })
        .collect();
    functions.sort_unstable_by_key(|id| id.as_id().as_bits());
    functions
}

fn declared_macros(db: &RootDatabase, krate: Crate) -> Vec<MacroId> {
    let mut macros: Vec<_> = crate_def_map(db, krate)
        .macro_definitions(db)
        .values()
        .copied()
        .collect();
    macros.sort_unstable_by_key(|id| id.as_id().as_bits());
    macros
}

fn warm_macros(db: &RootDatabase, macros: &[MacroId]) -> Vec<Weak<()>> {
    macros
        .iter()
        .map(|&mac| {
            mac.definition(db);
            ra_ap_hir_def::attrs::AttrFlags::query(db, mac.into());
            if let Some(key) = mac.declarative_expander_key(db) {
                key.expander(db);
            }
            Arc::downgrade(&native_macro_payload(db, mac).alive)
        })
        .collect()
}

fn expander_keys(db: &RootDatabase, macros: &[MacroId]) -> Vec<salsa::Id> {
    macros
        .iter()
        .filter_map(|&mac| mac.declarative_expander_key(db).map(|key| key.as_id()))
        .collect()
}

fn held_expanders(db: &mut RootDatabase, macros: &[MacroId]) -> u64 {
    let keys = expander_keys(db, macros);
    let mut held = 0;
    db.values_in_memory_for_inputs(&keys, false, true, &[], &mut |_, count| held += count);
    held
}

#[derive(Clone, Default)]
struct MacroExecutions(Arc<AtomicUsize>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for MacroExecutions {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if attrs.metadata().name() == "decl_macro_expander_query" {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn held_macro_values(db: &mut RootDatabase, macros: &[MacroId]) -> u64 {
    let keys: Vec<_> = macros.iter().map(AsId::as_id).collect();
    let mut held = 0;
    db.values_in_memory_for_inputs(
        &keys,
        false,
        true,
        &[
            "native_macro_payload",
            "MacroId::definition_",
            "attr_flag_bits",
        ],
        &mut |_, count| held += count,
    );
    held
}

#[derive(Debug, PartialEq, Eq)]
struct LocalBodies {
    bodies: Vec<DefWithBodyId>,
    blocks: Vec<BlockId>,
    macros: Vec<MacroId>,
}

impl LocalBodies {
    fn collect(db: &RootDatabase, krate: Crate) -> Self {
        let mut facts = Self {
            bodies: Vec::new(),
            blocks: Vec::new(),
            macros: Vec::new(),
        };
        facts.collect_map(db, crate_def_map(db, krate));
        let mut next = 0;
        while next < facts.bodies.len() {
            let body = &Body::with_source_map(db, facts.bodies[next]).0;
            for (block, map) in body.blocks(db) {
                if !facts.blocks.contains(&block) {
                    facts.blocks.push(block);
                    facts.collect_map(db, map);
                }
            }
            next += 1;
        }
        facts.bodies.sort_unstable_by_key(|id| id.as_id().as_bits());
        facts.blocks.sort_unstable_by_key(|id| id.as_id().as_bits());
        facts.macros.sort_unstable_by_key(|id| id.as_id().as_bits());
        facts
    }

    fn collect_map(&mut self, db: &RootDatabase, map: &ra_ap_hir_def::nameres::DefMap) {
        for &mac in map.macro_def_to_macro_id.values() {
            if !self.macros.contains(&mac) {
                self.macros.push(mac);
            }
        }
        let mut bodies = Vec::new();
        for (_, module) in map.modules(db) {
            for def in module.scope.declarations() {
                match def {
                    ModuleDefId::FunctionId(id) => bodies.push(id.into()),
                    ModuleDefId::ConstId(id) => bodies.push(id.into()),
                    ModuleDefId::StaticId(id) => bodies.push(id.into()),
                    ModuleDefId::AdtId(AdtId::EnumId(id)) => bodies.extend(
                        id.enum_variants(db)
                            .variants
                            .values()
                            .map(|(id, _)| DefWithBodyId::VariantId(*id)),
                    ),
                    ModuleDefId::TraitId(id) => {
                        bodies.extend(id.trait_items(db).items.iter().filter_map(
                            |(_, id)| match id {
                                AssocItemId::FunctionId(id) => Some(DefWithBodyId::FunctionId(*id)),
                                AssocItemId::ConstId(id) => Some(DefWithBodyId::ConstId(*id)),
                                _ => None,
                            },
                        ));
                    }
                    _ => {}
                }
            }
            for id in module.scope.impls() {
                bodies.extend(
                    id.impl_items(db)
                        .items
                        .iter()
                        .filter_map(|(_, id)| match id {
                            AssocItemId::FunctionId(id) => Some(DefWithBodyId::FunctionId(*id)),
                            AssocItemId::ConstId(id) => Some(DefWithBodyId::ConstId(*id)),
                            _ => None,
                        }),
                );
            }
        }
        for body in bodies {
            if !self.bodies.contains(&body) {
                self.bodies.push(body);
            }
        }
    }

    fn warm(&self, db: &RootDatabase) -> Vec<triomphe::Arc<Body>> {
        self.bodies
            .iter()
            .map(|&id| {
                Body::of(db, id);
                Body::with_source_map(db, id).0.clone()
            })
            .collect()
    }

    fn held(&self, db: &mut RootDatabase) -> u64 {
        let keys: Vec<_> = self.bodies.iter().map(AsId::as_id).collect();
        let mut held = 0;
        db.values_in_memory_for_inputs(
            &keys,
            false,
            true,
            &["Body::of_", "Body::with_source_map_"],
            &mut |_, count| held += count,
        );
        held
    }
}

#[derive(Clone, Default)]
struct LocalExecutions {
    blocks: Arc<AtomicUsize>,
    bodies: Arc<AtomicUsize>,
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LocalExecutions {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        match attrs.metadata().name() {
            "block_def_map_query" => {
                self.blocks.fetch_add(1, Ordering::SeqCst);
            }
            "body_with_source_map_query" => {
                self.bodies.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }
    }
}

fn associated_functions(db: &RootDatabase, krate: Crate) -> Vec<FunctionId> {
    let mut functions = Vec::new();
    for (_, module) in crate_def_map(db, krate).modules(db) {
        let traits = module.scope.declarations().filter_map(|def| match def {
            ModuleDefId::TraitId(id) => Some(id),
            _ => None,
        });
        for items in traits
            .map(|id| &id.trait_items(db).items)
            .chain(module.scope.impls().map(|id| &id.impl_items(db).items))
        {
            functions.extend(items.iter().filter_map(|(_, id)| match id {
                AssocItemId::FunctionId(id) => Some(*id),
                _ => None,
            }));
        }
    }
    functions.sort_unstable_by_key(|id| id.as_id().as_bits());
    functions
}

fn associated_query_keys(db: &RootDatabase, krate: Crate) -> Vec<salsa::Id> {
    let mut keys = Vec::new();
    for (_, module) in crate_def_map(db, krate).modules(db) {
        for def in module.scope.declarations() {
            if let ModuleDefId::TraitId(id) = def {
                let members = id.trait_items(db);
                keys.extend(members.items.iter().map(|(_, id)| id.as_id()));
                keys.extend(members.macro_calls().map(|(_, id)| id.as_id()));
            }
        }
        for id in module.scope.impls() {
            let members = id.impl_items(db);
            keys.extend(members.items.iter().map(|(_, id)| id.as_id()));
            keys.extend(members.macro_calls().map(|(_, id)| id.as_id()));
        }
    }
    keys
}

#[derive(Clone, Default)]
struct MemberExecutions(Arc<AtomicUsize>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for MemberExecutions {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if matches!(
            attrs.metadata().name(),
            "trait_items_with_diagnostics_query" | "impl_items_with_diagnostics_query"
        ) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn warm_items(db: &RootDatabase, functions: &[FunctionId]) -> Vec<Weak<()>> {
    functions
        .iter()
        .map(|&function| {
            ra_ap_hir_def::expr_store::body::Body::with_source_map(db, function.into());
            Arc::downgrade(&native_item_payload(db, function).alive)
        })
        .collect()
}

fn declared_context_keys(db: &mut RootDatabase, krate: Crate) -> Vec<salsa::Id> {
    let mut seeds = vec![krate.as_id()];
    seeds.extend(crate_declared_query_keys(db, krate));
    db.tracked_output_keys(&seeds)
}

fn held_item_values(db: &mut RootDatabase, functions: &[FunctionId]) -> u64 {
    let keys: Vec<_> = functions.iter().map(AsId::as_id).collect();
    let mut held = 0;
    db.values_in_memory_for_inputs(
        &keys,
        false,
        true,
        &["native_item_payload", "Body::with_source_map_"],
        &mut |_, count| held += count,
    );
    held
}

fn declared_variants(db: &RootDatabase, krate: Crate) -> (Vec<EnumVariantId>, usize) {
    let mut variants = Vec::new();
    let mut inactive = 0;
    for (_, module) in crate_def_map(db, krate).modules(db) {
        for def in module.scope.declarations() {
            if let ModuleDefId::AdtId(AdtId::EnumId(id)) = def {
                let (members, diagnostics) = id.enum_variants_with_diagnostics(db);
                variants.extend(members.variants.values().map(|(id, _)| *id));
                inactive += diagnostics.len();
            }
        }
    }
    variants.sort_unstable_by_key(|id| id.as_id().as_bits());
    (variants, inactive)
}

#[derive(Clone, Default)]
struct VariantExecutions(Arc<AtomicUsize>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for VariantExecutions {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if attrs.metadata().name() == "enum_variants_query" {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

struct VariantValues {
    body: triomphe::Arc<Body>,
    fields: triomphe::Arc<VariantFields>,
}

impl VariantValues {
    fn assert_held(&self, expected: bool) {
        // Triomphe has no weak pointers. Exclude this test's one retained witness;
        // count == 1 proves that no database owner still holds the original value.
        assert_eq!(triomphe::Arc::strong_count(&self.body) > 1, expected);
        assert_eq!(triomphe::Arc::strong_count(&self.fields) > 1, expected);
    }
}

fn warm_variants(db: &RootDatabase, variants: &[EnumVariantId]) -> Vec<VariantValues> {
    variants
        .iter()
        .map(|&variant| {
            let body = Body::with_source_map(db, variant.into());
            variant.fields(db);
            let fields = VariantFields::with_source_map(db, variant.into());
            VariantValues {
                body: triomphe::Arc::clone(&body.0),
                fields: triomphe::Arc::clone(&fields.0),
            }
        })
        .collect()
}

fn held_variant_values(db: &mut RootDatabase, variants: &[EnumVariantId]) -> u64 {
    let keys: Vec<_> = variants.iter().map(AsId::as_id).collect();
    let mut held = 0;
    db.values_in_memory_for_inputs(
        &keys,
        false,
        true,
        &[
            "Body::with_source_map_",
            "VariantFields::of_",
            "VariantFields::with_source_map_",
        ],
        &mut |_, count| held += count,
    );
    held
}

#[test]
fn enum_variants_retire_real_bodies_and_fields_without_collecting_lists() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for count in [1, 4, 16] {
        let mut source = String::from(
            "extern crate unused; pub use unused::Shared;\n\
             macro_rules! make { () => { pub enum Generated { Made = 2 } } } make!();\n\
             pub enum Shapes { Unit, Tuple(u8), Record { value: u8 } }\n\
             pub enum Local { Default = 1,\n",
        );
        for variant in 0..count {
            source.push_str(&format!(
                "#[cfg(variant = \"{variant}\")] Selected{variant} = {},\n",
                variant + 2
            ));
        }
        source.push_str("}\n");
        for restored in [false, true] {
            salsa::set_spill_store(Some(Arc::new(Store::default())));
            let executions = VariantExecutions::default();
            let subscriber = tracing_subscriber::registry().with(executions.clone());
            tracing::subscriber::with_default(subscriber, || {
                let mut fixture = Fixture::build_with_dependency(
                    &source,
                    count,
                    "#[repr(u8)] pub enum Shared { Unit = 3, Tuple(u8) = 4 }",
                );
                fixture.add_dependency();
                let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
                    .iter()
                    .copied()
                    .find(|krate| *krate != fixture.krate && !fixture.contexts.contains(krate))
                    .unwrap();
                let (ordinary, inactive) = declared_variants(&fixture.db, fixture.krate);
                assert_eq!(ordinary.len(), 5);
                assert_eq!(inactive, count);
                let variants: Vec<_> = fixture
                    .contexts
                    .iter()
                    .map(|&krate| {
                        let (variants, inactive) = declared_variants(&fixture.db, krate);
                        assert_eq!(variants.len(), 6);
                        assert_eq!(inactive, count - 1);
                        variants
                    })
                    .collect();
                let (shared, _) = declared_variants(&fixture.db, dependency);
                assert_eq!(shared.len(), 2);
                for items in &variants {
                    warm_variants(&fixture.db, items);
                    warm_variants(&fixture.db, &shared);
                }
                warm_variants(&fixture.db, &ordinary);
                let collected = executions.0.load(Ordering::SeqCst);
                assert!(collected > 0);
                if restored {
                    fixture.restore();
                }
                let ordinary_values = warm_variants(&fixture.db, &ordinary);
                let shared_values = warm_variants(&fixture.db, &shared);
                let values: Vec<_> = variants
                    .iter()
                    .map(|items| warm_variants(&fixture.db, items))
                    .collect();
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    for _ in 0..2 {
                        let keys = declared_context_keys(&mut fixture.db, krate);
                        assert!(variants[index].iter().all(|id| keys.contains(&id.as_id())));
                        assert!(
                            ordinary
                                .iter()
                                .chain(&shared)
                                .all(|id| !keys.contains(&id.as_id()))
                        );
                        fixture.db.values_in_memory_for_inputs(
                            &keys,
                            true,
                            false,
                            &[],
                            &mut |_, _| {},
                        );
                        fixture.db.spill_persisted_for_inputs(&keys);
                        assert_eq!(held_variant_values(&mut fixture.db, &variants[index]), 0);
                        let mut lists = 0;
                        fixture.db.values_in_memory_for_inputs(
                            &keys,
                            false,
                            true,
                            &["EnumVariants::of_"],
                            &mut |_, count| lists += count,
                        );
                        assert_eq!(
                            lists, 0,
                            "completed variant lists are encoded, not resident"
                        );
                    }
                    for (other, values) in values.iter().enumerate() {
                        for value in values {
                            value.assert_held(other > index);
                        }
                    }
                    for value in ordinary_values.iter().chain(&shared_values) {
                        value.assert_held(true);
                    }
                    assert_eq!(held_variant_values(&mut fixture.db, &ordinary), 15);
                    assert_eq!(held_variant_values(&mut fixture.db, &shared), 6);
                }
                assert_eq!(executions.0.load(Ordering::SeqCst), collected);
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    let (current, inactive) = declared_variants(&fixture.db, krate);
                    assert_eq!(current, variants[index]);
                    assert_eq!(inactive, count - 1);
                    warm_variants(&fixture.db, &current);
                    assert_eq!(held_variant_values(&mut fixture.db, &current), 18);
                }
                assert_eq!(
                    executions.0.load(Ordering::SeqCst),
                    collected,
                    "selection and re-entry reuse saved variant lists"
                );
            });
        }
    }
}

#[test]
fn enum_variant_selection_skips_untouched_and_stale_lists() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        salsa::set_spill_store(Some(Arc::new(Store::default())));
        let executions = VariantExecutions::default();
        let subscriber = tracing_subscriber::registry().with(executions.clone());
        tracing::subscriber::with_default(subscriber, || {
            let mut fixture = Fixture::build("pub enum Local { Original = 1 }", 1);
            let context = fixture.contexts[0];
            crate_def_map(&fixture.db, context);
            if restored {
                fixture.restore();
            }
            declared_context_keys(&mut fixture.db, context);
            assert_eq!(executions.0.load(Ordering::SeqCst), 0);
            let (previous, _) = declared_variants(&fixture.db, context);
            assert_eq!(previous.len(), 1);
            warm_variants(&fixture.db, &previous);
            assert_eq!(executions.0.load(Ordering::SeqCst), 1);
            let mut change = FileChange::default();
            change.change_file(
                FileId::from_raw(2),
                Some("pub enum Local { Replacement = 2 }".into()),
            );
            change.apply(&mut fixture.db);
            let keys = declared_context_keys(&mut fixture.db, context);
            assert_eq!(
                executions.0.load(Ordering::SeqCst),
                1,
                "retirement does not validate stale variant lists"
            );
            assert!(previous.iter().all(|id| !keys.contains(&id.as_id())));
            let (current, _) = declared_variants(&fixture.db, context);
            assert_eq!(current.len(), 1);
            assert_ne!(current, previous);
            let values = warm_variants(&fixture.db, &current);
            let keys = declared_context_keys(&mut fixture.db, context);
            assert!(current.iter().all(|id| keys.contains(&id.as_id())));
            assert!(previous.iter().all(|id| !keys.contains(&id.as_id())));
            fixture
                .db
                .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
            fixture.db.spill_persisted_for_inputs(&keys);
            assert_eq!(held_variant_values(&mut fixture.db, &current), 0);
            for value in values {
                value.assert_held(false);
            }
            let collected = executions.0.load(Ordering::SeqCst);
            assert_eq!(declared_variants(&fixture.db, context).0, current);
            assert_eq!(executions.0.load(Ordering::SeqCst), collected);
        });
    }
}

#[test]
fn associated_locations_retire_method_bodies_without_collecting_members() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for count in [1, 4, 16] {
        let mut source = String::from(
            "extern crate unused; pub use unused::{Dependency, Shared};\n\
             macro_rules! member { () => { fn generated() {} } }\n\
             pub trait Local { fn defaulted() {} fn required(); type Item; const VALUE: u8 = 1; member!(); }\n\
             pub struct LocalType;\n\
             impl LocalType { pub fn inherent() {} member!(); }\n\
             impl Local for LocalType { fn required() {} type Item = u8; const VALUE: u8 = 2; }\n",
        );
        for variant in 0..count {
            source.push_str(&format!(
                "impl LocalType {{ #[cfg(variant = \"{variant}\")] fn selected() {{ let _ = {variant}; }} }}\n"
            ));
        }
        for restored in [false, true] {
            salsa::set_spill_store(Some(Arc::new(Store::default())));
            let executions = MemberExecutions::default();
            let subscriber = tracing_subscriber::registry().with(executions.clone());
            tracing::subscriber::with_default(subscriber, || {
                let mut fixture = Fixture::build_with_dependency(
                    &source,
                    count,
                    "pub struct Dependency; pub trait Shared { fn shared() {} } impl Dependency { pub fn shared() {} }",
                );
                fixture.add_dependency();
                let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
                    .iter()
                    .copied()
                    .find(|krate| *krate != fixture.krate && !fixture.contexts.contains(krate))
                    .unwrap();
                let ordinary = associated_functions(&fixture.db, fixture.krate);
                assert_eq!(ordinary.len(), 6);
                let functions: Vec<_> = fixture
                    .contexts
                    .iter()
                    .map(|&krate| associated_functions(&fixture.db, krate))
                    .collect();
                assert!(functions.iter().all(|items| items.len() == 7));
                let members: Vec<_> = fixture
                    .contexts
                    .iter()
                    .map(|&krate| associated_query_keys(&fixture.db, krate))
                    .collect();
                assert!(
                    members.iter().all(|keys| keys.len() == 13),
                    "methods, consts, type aliases and macro calls"
                );
                // Shared member work can first be computed while processing a cfg copy.
                let shared = associated_functions(&fixture.db, dependency);
                assert_eq!(shared.len(), 2);
                for items in functions.iter().chain([&ordinary, &shared]) {
                    warm_items(&fixture.db, items);
                }
                let collected = executions.0.load(Ordering::SeqCst);
                assert!(collected > 0);
                if restored {
                    fixture.restore();
                }
                let ordinary_markers = warm_items(&fixture.db, &ordinary);
                let shared_markers = warm_items(&fixture.db, &shared);
                let markers: Vec<_> = functions
                    .iter()
                    .map(|items| warm_items(&fixture.db, items))
                    .collect();
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    let keys = declared_context_keys(&mut fixture.db, krate);
                    assert!(
                        functions[index].iter().all(|id| keys.contains(&id.as_id())),
                        "associated method keys must be selected"
                    );
                    assert!(members[index].iter().all(|id| keys.contains(id)));
                    assert!(
                        ordinary
                            .iter()
                            .chain(&shared)
                            .all(|id| !keys.contains(&id.as_id()))
                    );
                    for _ in 0..2 {
                        fixture.db.values_in_memory_for_inputs(
                            &keys,
                            true,
                            false,
                            &[],
                            &mut |_, _| {},
                        );
                        fixture.db.spill_persisted_for_inputs(&keys);
                        assert_eq!(held_item_values(&mut fixture.db, &functions[index]), 0);
                    }
                    for (other, markers) in markers.iter().enumerate() {
                        assert!(
                            markers
                                .iter()
                                .all(|marker| (marker.strong_count() > 0) == (other > index))
                        );
                    }
                    assert!(
                        ordinary_markers
                            .iter()
                            .chain(&shared_markers)
                            .all(|marker| marker.strong_count() > 0)
                    );
                    assert_eq!(
                        held_item_values(&mut fixture.db, &ordinary),
                        2 * ordinary.len() as u64
                    );
                    assert_eq!(
                        held_item_values(&mut fixture.db, &shared),
                        2 * shared.len() as u64
                    );
                }
                assert_eq!(
                    executions.0.load(Ordering::SeqCst),
                    collected,
                    "retirement must only decode existing member results"
                );
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    assert_eq!(associated_functions(&fixture.db, krate), functions[index]);
                    warm_items(&fixture.db, &functions[index]);
                    assert_eq!(held_item_values(&mut fixture.db, &functions[index]), 14);
                }
                assert_eq!(
                    executions.0.load(Ordering::SeqCst),
                    collected,
                    "re-entry must decode saved member lists"
                );
            });
        }
    }
}

#[test]
fn associated_location_selection_skips_untouched_and_stale_member_results() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        salsa::set_spill_store(Some(Arc::new(Store::default())));
        let executions = MemberExecutions::default();
        let subscriber = tracing_subscriber::registry().with(executions.clone());
        tracing::subscriber::with_default(subscriber, || {
            let mut fixture = Fixture::build(
                "pub trait Local { fn original() {} } pub struct LocalType; impl LocalType { pub fn original() {} }",
                1,
            );
            let context = fixture.contexts[0];
            crate_def_map(&fixture.db, context);
            if restored {
                fixture.restore();
            }
            declared_context_keys(&mut fixture.db, context);
            assert_eq!(
                executions.0.load(Ordering::SeqCst),
                0,
                "untouched members are not collected to retire them"
            );
            let previous = associated_functions(&fixture.db, context);
            assert_eq!(previous.len(), 2);
            warm_items(&fixture.db, &previous);
            let collected = executions.0.load(Ordering::SeqCst);
            assert_eq!(collected, 2);
            let mut change = FileChange::default();
            change.change_file(FileId::from_raw(2), Some(
                "pub trait Local { fn replacement() {} } pub struct LocalType; impl LocalType { pub fn replacement() {} }".into()));
            change.apply(&mut fixture.db);
            let keys = declared_context_keys(&mut fixture.db, context);
            assert_eq!(
                executions.0.load(Ordering::SeqCst),
                collected,
                "stale members are not validated merely for retirement"
            );
            assert!(previous.iter().all(|id| !keys.contains(&id.as_id())));
            let current = associated_functions(&fixture.db, context);
            assert_eq!(current.len(), 2);
            assert_ne!(previous, current);
            let markers = warm_items(&fixture.db, &current);
            let keys = declared_context_keys(&mut fixture.db, context);
            assert!(current.iter().all(|id| keys.contains(&id.as_id())));
            assert!(previous.iter().all(|id| !keys.contains(&id.as_id())));
            fixture
                .db
                .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
            fixture.db.spill_persisted_for_inputs(&keys);
            assert_eq!(held_item_values(&mut fixture.db, &current), 0);
            assert!(markers.iter().all(|marker| marker.strong_count() == 0));
            let collected = executions.0.load(Ordering::SeqCst);
            assert_eq!(associated_functions(&fixture.db, context), current);
            assert_eq!(executions.0.load(Ordering::SeqCst), collected);
        });
    }
}

#[test]
fn declared_locations_retire_cfg_item_values_without_retiring_imported_work() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for count in [1, 4, 16] {
        let mut source = String::from(
            "extern crate unused; pub use unused::Dependency; use unused::shared;\n\
             macro_rules! make { () => { pub fn generated() {} } } make!();\n\
             pub mod nested { pub fn inside() {} }\n\
             pub fn always() {}\n",
        );
        for variant in 0..count {
            source.push_str(&format!(
                "#[cfg(variant = \"{variant}\")] pub fn selected() {{ let _ = {variant}; }}\n"
            ));
        }
        for restored in [false, true] {
            salsa::set_spill_store(Some(Arc::new(Store::default())));
            let executions = MapExecutions::default();
            let subscriber = tracing_subscriber::registry().with(executions.clone());
            tracing::subscriber::with_default(subscriber, || {
                let mut fixture = Fixture::build(&source, count);
                fixture.add_dependency();
                let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
                    .iter()
                    .copied()
                    .find(|krate| *krate != fixture.krate && !fixture.contexts.contains(krate))
                    .unwrap();
                let ordinary = declared_functions(&fixture.db, fixture.krate);
                assert_eq!(ordinary.len(), 3, "ordinary cfg excludes selected()");
                let functions: Vec<_> = fixture
                    .contexts
                    .iter()
                    .map(|&krate| declared_functions(&fixture.db, krate))
                    .collect();
                assert!(functions.iter().all(|items| items.len() == 4));
                // Shared payloads are first warmed while processing the first cfg copy.
                for items in &functions {
                    warm_items(&fixture.db, items);
                    warm_items(&fixture.db, &declared_functions(&fixture.db, dependency));
                }
                warm_items(&fixture.db, &ordinary);
                if restored {
                    fixture.restore();
                }
                let shared = declared_functions(&fixture.db, dependency);
                assert_eq!(shared.len(), 1);
                let shared_markers = warm_items(&fixture.db, &shared);
                let ordinary_markers = warm_items(&fixture.db, &ordinary);
                let markers: Vec<_> = functions
                    .iter()
                    .map(|items| warm_items(&fixture.db, items))
                    .collect();
                let map_count = count + 2;
                assert_eq!(executions.0.load(Ordering::SeqCst), map_count);
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    assert_eq!(declared_functions(&fixture.db, krate), functions[index]);
                    assert!(
                        crate_def_map(&fixture.db, krate)
                            .modules(&fixture.db)
                            .any(|(_, module)| {
                                module
                                    .scope
                                    .values()
                                    .any(|(_, item)| item.def == ModuleDefId::FunctionId(shared[0]))
                            }),
                        "the fixture must actually import shared()"
                    );
                    let keys = declared_context_keys(&mut fixture.db, krate);
                    assert!(functions[index].iter().all(|id| keys.contains(&id.as_id())));
                    assert!(
                        ordinary
                            .iter()
                            .chain(&shared)
                            .all(|id| !keys.contains(&id.as_id()))
                    );
                    for _ in 0..2 {
                        fixture.db.values_in_memory_for_inputs(
                            &keys,
                            true,
                            false,
                            &[],
                            &mut |_, _| {},
                        );
                        fixture.db.spill_persisted_for_inputs(&keys);
                        assert_eq!(held_item_values(&mut fixture.db, &functions[index]), 0);
                    }
                    for (other, markers) in markers.iter().enumerate() {
                        assert!(
                            markers
                                .iter()
                                .all(|marker| { (marker.strong_count() > 0) == (other > index) }),
                            "only completed cfg copies should release original payloads"
                        );
                    }
                    assert!(
                        ordinary_markers
                            .iter()
                            .chain(&shared_markers)
                            .all(|marker| marker.strong_count() > 0)
                    );
                    assert_eq!(
                        held_item_values(&mut fixture.db, &ordinary),
                        2 * ordinary.len() as u64
                    );
                    assert_eq!(held_item_values(&mut fixture.db, &shared), 2);
                }
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    assert_eq!(declared_functions(&fixture.db, krate), functions[index]);
                    for &function in &functions[index] {
                        assert_eq!(
                            native_item_payload(&fixture.db, function).bytes,
                            vec![function.as_id().as_bits() as u8; 4096]
                        );
                        ra_ap_hir_def::expr_store::body::Body::with_source_map(
                            &fixture.db,
                            function.into(),
                        );
                    }
                    assert_eq!(held_item_values(&mut fixture.db, &functions[index]), 8);
                }
                assert_eq!(
                    executions.0.load(Ordering::SeqCst),
                    map_count,
                    "re-entry decodes maps without collecting them"
                );
            });
        }
    }
}

#[test]
fn local_legacy_macros_retire_without_selecting_inherited_dependency_work() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for count in [1, 4, 16] {
        let mut source = String::from(
            "#[macro_use] extern crate unused; use unused::shared;\n\
             macro_rules! inherited { () => {} }\n\
             macro_rules! same { () => {} }\n\
             macro_rules! same { () => {} }\n\
             macro_rules! make { () => { macro_rules! generated { () => {} } } } make!();\n\
             #[macro_use] mod nested {\n\
                 macro_rules! inside { () => {} }\n\
                 macro_rules! same { () => {} }\n\
             }\n\
             pub mod inheritor {}\n\
             #[macro_export] macro_rules! exported { () => {} }\n",
        );
        for variant in 0..count {
            source.push_str(&format!(
                "#[cfg(variant = \"{variant}\")] macro_rules! selected {{ () => {{}} }}\n"
            ));
        }
        for restored in [false, true] {
            salsa::set_spill_store(Some(Arc::new(Store::default())));
            let executions = MapExecutions::default();
            let compiled = MacroExecutions::default();
            let subscriber = tracing_subscriber::registry()
                .with(executions.clone())
                .with(compiled.clone());
            tracing::subscriber::with_default(subscriber, || {
                let mut fixture = Fixture::build_with_dependency(
                    &source,
                    count,
                    "#[macro_export] macro_rules! shared { () => {} }\n\
                     macro_rules! private { () => {} }",
                );
                fixture.add_dependency();
                let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
                    .iter()
                    .copied()
                    .find(|krate| *krate != fixture.krate && !fixture.contexts.contains(krate))
                    .unwrap();
                let ordinary = declared_macros(&fixture.db, fixture.krate);
                let shared = declared_macros(&fixture.db, dependency);
                assert_eq!(ordinary.len(), 8);
                assert_eq!(shared.len(), 2);
                let macros: Vec<_> = fixture
                    .contexts
                    .iter()
                    .map(|&krate| declared_macros(&fixture.db, krate))
                    .collect();
                assert!(macros.iter().all(|items| items.len() == 9));
                for items in &macros {
                    warm_macros(&fixture.db, items);
                    warm_macros(&fixture.db, &shared);
                }
                warm_macros(&fixture.db, &ordinary);
                if restored {
                    fixture.restore();
                }
                let shared_markers = warm_macros(&fixture.db, &shared);
                let ordinary_markers = warm_macros(&fixture.db, &ordinary);
                let markers: Vec<_> = macros
                    .iter()
                    .map(|items| warm_macros(&fixture.db, items))
                    .collect();
                let collected = executions.0.load(Ordering::SeqCst);
                let compiled_before = compiled.0.load(Ordering::SeqCst);
                assert_eq!(collected, count + 2);
                assert_eq!(held_expanders(&mut fixture.db, &ordinary), 8);
                assert_eq!(held_expanders(&mut fixture.db, &shared), 2);
                for items in &macros {
                    assert_eq!(held_expanders(&mut fixture.db, items), 9);
                }
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    let map = crate_def_map(&fixture.db, krate);
                    let visible_legacy = map
                        .modules(&fixture.db)
                        .flat_map(|(_, module)| module.scope.legacy_macros())
                        .map(|(_, ids)| ids.len())
                        .sum::<usize>();
                    assert!(visible_legacy > macros[index].len());
                    assert!(
                        map.modules(&fixture.db).any(|(_, module)| module.scope.entries().any(
                            |(_, entry)| entry.take_macros().is_some_and(|id| shared.contains(&id))
                        )),
                        "the dependency macro must actually be imported"
                    );
                    let keys = declared_context_keys(&mut fixture.db, krate);
                    assert!(macros[index].iter().all(|id| keys.contains(&id.as_id())));
                    assert!(
                        expander_keys(&fixture.db, &macros[index])
                            .iter()
                            .all(|key| keys.contains(key))
                    );
                    assert!(
                        expander_keys(&fixture.db, &ordinary)
                            .iter()
                            .chain(&expander_keys(&fixture.db, &shared))
                            .all(|key| !keys.contains(key))
                    );
                    assert!(
                        ordinary
                            .iter()
                            .chain(&shared)
                            .all(|id| !keys.contains(&id.as_id()))
                    );
                    for _ in 0..2 {
                        fixture.db.values_in_memory_for_inputs(
                            &keys,
                            true,
                            false,
                            &[],
                            &mut |_, _| {},
                        );
                        fixture.db.spill_persisted_for_inputs(&keys);
                        assert_eq!(held_macro_values(&mut fixture.db, &macros[index]), 0);
                        assert_eq!(held_expanders(&mut fixture.db, &macros[index]), 0);
                    }
                    for (other, markers) in markers.iter().enumerate() {
                        assert!(
                            markers
                                .iter()
                                .all(|marker| { (marker.strong_count() > 0) == (other > index) })
                        );
                        assert_eq!(
                            held_macro_values(&mut fixture.db, &macros[other]),
                            if other > index { 27 } else { 0 }
                        );
                        assert_eq!(
                            held_expanders(&mut fixture.db, &macros[other]),
                            if other > index { 9 } else { 0 }
                        );
                    }
                    assert!(
                        ordinary_markers
                            .iter()
                            .chain(&shared_markers)
                            .all(|marker| marker.strong_count() > 0)
                    );
                    assert_eq!(held_macro_values(&mut fixture.db, &ordinary), 24);
                    assert_eq!(held_macro_values(&mut fixture.db, &shared), 6);
                    assert_eq!(held_expanders(&mut fixture.db, &ordinary), 8);
                    assert_eq!(held_expanders(&mut fixture.db, &shared), 2);
                    assert_eq!(
                        compiled.0.load(Ordering::SeqCst),
                        compiled_before,
                        "selection and retirement must not compile macros"
                    );
                }
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    assert_eq!(declared_macros(&fixture.db, krate), macros[index]);
                    for &mac in &macros[index] {
                        assert_eq!(
                            native_macro_payload(&fixture.db, mac).bytes,
                            vec![mac.as_id().as_bits() as u8; 4096]
                        );
                    }
                    warm_macros(&fixture.db, &macros[index]);
                    assert_eq!(held_macro_values(&mut fixture.db, &macros[index]), 27);
                    assert_eq!(held_expanders(&mut fixture.db, &macros[index]), 9);
                    assert_eq!(
                        compiled.0.load(Ordering::SeqCst),
                        compiled_before + (index + 1) * 9,
                        "re-entry compiles only this context's retired definitions"
                    );
                }
                assert_eq!(executions.0.load(Ordering::SeqCst), collected);
            });
        }
    }
}

#[test]
fn legacy_macro_selection_follows_the_current_map_after_an_edit() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        salsa::set_spill_store(Some(Arc::new(Store::default())));
        let mut fixture = Fixture::build("macro_rules! original { () => {} }", 1);
        let context = fixture.contexts[0];
        let previous = declared_macros(&fixture.db, context);
        assert_eq!(previous.len(), 1);
        warm_macros(&fixture.db, &previous);
        if restored {
            fixture.restore();
        }
        let ordinary = declared_macros(&fixture.db, fixture.krate);
        let ordinary_markers = warm_macros(&fixture.db, &ordinary);
        let mut change = FileChange::default();
        change.change_file(
            FileId::from_raw(2),
            Some("macro_rules! replacement { () => {} }".into()),
        );
        change.apply(&mut fixture.db);
        let current = declared_macros(&fixture.db, context);
        assert_eq!(current.len(), 1);
        assert_ne!(current, previous);
        let markers = warm_macros(&fixture.db, &current);
        let keys = declared_context_keys(&mut fixture.db, context);
        let current_expanders = expander_keys(&fixture.db, &current);
        assert!(current_expanders.iter().all(|key| keys.contains(key)));
        assert!(
            expander_keys(&fixture.db, &previous)
                .iter()
                .all(|key| !keys.contains(key))
        );
        assert!(
            expander_keys(&fixture.db, &ordinary)
                .iter()
                .all(|key| !keys.contains(key))
        );
        assert!(current.iter().all(|id| keys.contains(&id.as_id())));
        assert!(
            previous
                .iter()
                .chain(&ordinary)
                .all(|id| !keys.contains(&id.as_id()))
        );
        fixture
            .db
            .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
        fixture.db.spill_persisted_for_inputs(&keys);
        assert_eq!(held_macro_values(&mut fixture.db, &current), 0);
        assert_eq!(held_expanders(&mut fixture.db, &current), 0);
        assert_eq!(held_expanders(&mut fixture.db, &ordinary), 1);
        assert!(markers.iter().all(|marker| marker.strong_count() == 0));
        assert!(
            ordinary_markers
                .iter()
                .all(|marker| marker.strong_count() > 0)
        );
        assert_eq!(declared_macros(&fixture.db, context), current);
        warm_macros(&fixture.db, &current);
        assert_eq!(held_macro_values(&mut fixture.db, &current), 3);
        assert_eq!(held_expanders(&mut fixture.db, &current), 1);
    }
}

#[test]
fn restored_macro_selection_does_not_compile_missing_expanders() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let compiled = MacroExecutions::default();
    let subscriber = tracing_subscriber::registry().with(compiled.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut fixture = Fixture::build("macro_rules! local { () => {} }", 1);
        let context = fixture.contexts[0];
        let macros = declared_macros(&fixture.db, context);
        assert_eq!(held_expanders(&mut fixture.db, &macros), 1);
        let before = compiled.0.load(Ordering::SeqCst);
        assert_eq!(before, 1);
        fixture.restore();
        for _ in 0..2 {
            let keys = declared_context_keys(&mut fixture.db, context);
            assert!(
                expander_keys(&fixture.db, &macros)
                    .iter()
                    .all(|key| keys.contains(key))
            );
            assert_eq!(held_expanders(&mut fixture.db, &macros), 0);
            fixture
                .db
                .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
            fixture.db.spill_persisted_for_inputs(&keys);
            assert_eq!(
                compiled.0.load(Ordering::SeqCst),
                before,
                "selection must not compile non-persisted rules after restore"
            );
        }
        warm_macros(&fixture.db, &macros);
        assert_eq!(held_expanders(&mut fixture.db, &macros), 1);
        assert_eq!(compiled.0.load(Ordering::SeqCst), before + 1);
    });
}

#[test]
fn declarative_expander_keys_preserve_the_defining_crate_cfg() {
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build(
        "#[cfg_attr(variant = \"0\", rustc_macro_transparency = \"opaque\")]\n\
         macro_rules! local { () => {} }",
        1,
    );
    let mac = declared_macros(&fixture.db, fixture.krate)[0];
    let ordinary = mac.declarative_expander_key(&fixture.db).unwrap();
    let context = ra_ap_hir_expand::declarative::DeclarativeMacroKey::new(
        &fixture.db,
        ordinary.ast_id(&fixture.db),
        fixture.contexts[0],
    );
    assert_ne!(
        ordinary, context,
        "one site in two cfg sets needs distinct memos"
    );
    assert_eq!(
        ordinary.expander(&fixture.db).transparency,
        ra_ap_hir_expand::hygiene::Transparency::SemiOpaque
    );
    assert_eq!(
        context.expander(&fixture.db).transparency,
        ra_ap_hir_expand::hygiene::Transparency::Opaque
    );
    let ordinary_key = ordinary.as_id();
    let context_key = context.as_id();
    fixture
        .db
        .values_in_memory_for_inputs(&[context_key], true, false, &[], &mut |_, _| {});
    let mut remaining = 0;
    fixture
        .db
        .values_in_memory_for_inputs(&[ordinary_key], false, true, &[], &mut |_, n| {
            remaining += n
        });
    assert_eq!(remaining, 1);
}

#[test]
fn modern_macro_expanders_preserve_expansion_after_retirement_and_edits() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        salsa::set_spill_store(Some(Arc::new(Store::default())));
        let mut fixture = Fixture::build(
            "pub macro make() { pub fn before() {} } make!();\n\
             #[rustc_builtin_macro] macro_rules! line { () => {} }",
            1,
        );
        let context = fixture.contexts[0];
        let macros = declared_macros(&fixture.db, context);
        assert_eq!(macros.len(), 2);
        assert!(macros.iter().any(|mac| matches!(mac, MacroId::Macro2Id(_))));
        assert_eq!(
            expander_keys(&fixture.db, &macros).len(),
            1,
            "builtins must not allocate a declarative expander key"
        );
        let ordinary = declared_macros(&fixture.db, fixture.krate);
        warm_macros(&fixture.db, &macros);
        warm_macros(&fixture.db, &ordinary);
        let before = declared_functions(&fixture.db, context);
        assert_eq!(before.len(), 1);
        if restored {
            fixture.restore();
            warm_macros(&fixture.db, &macros);
            warm_macros(&fixture.db, &ordinary);
        }
        let keys = declared_context_keys(&mut fixture.db, context);
        assert!(
            expander_keys(&fixture.db, &macros)
                .iter()
                .all(|key| keys.contains(key))
        );
        assert!(
            expander_keys(&fixture.db, &ordinary)
                .iter()
                .all(|key| !keys.contains(key))
        );
        fixture
            .db
            .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
        fixture.db.spill_persisted_for_inputs(&keys);
        assert_eq!(held_expanders(&mut fixture.db, &macros), 0);
        assert_eq!(held_expanders(&mut fixture.db, &ordinary), 1);
        assert_eq!(declared_functions(&fixture.db, context), before);
        warm_macros(&fixture.db, &macros);
        assert_eq!(held_expanders(&mut fixture.db, &macros), 1);

        let mut change = FileChange::default();
        change.change_file(
            FileId::from_raw(2),
            Some(
                "pub macro make() { pub fn after() {} pub fn added() {} } make!();\n\
             #[rustc_builtin_macro] macro_rules! line { () => {} }"
                    .into(),
            ),
        );
        change.apply(&mut fixture.db);
        let current = declared_macros(&fixture.db, context);
        warm_macros(&fixture.db, &current);
        let after = declared_functions(&fixture.db, context);
        let mut names: Vec<_> = after
            .iter()
            .map(|&id| {
                ra_ap_hir_def::signatures::FunctionSignature::of(&fixture.db, id)
                    .name
                    .display(&fixture.db, Edition::CURRENT)
                    .to_string()
            })
            .collect();
        names.sort();
        assert_eq!(names, ["added", "after"]);
        let keys = declared_context_keys(&mut fixture.db, context);
        fixture
            .db
            .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
        fixture.db.spill_persisted_for_inputs(&keys);
        assert_eq!(held_expanders(&mut fixture.db, &current), 0);
        assert_eq!(declared_functions(&fixture.db, context), after);
        assert_eq!(declared_functions(&fixture.db, fixture.krate).len(), 1);
    }
}

/// Capture actual tree locations before restore; warming uses the normal RA queries.
#[derive(Debug)]
struct TreeLocations {
    files: Vec<HirFileId>,
    blocks: Vec<BlockId>,
}

impl TreeLocations {
    fn collect(db: &RootDatabase, krate: Crate, bodies: &LocalBodies) -> Self {
        let mut files = Vec::new();
        let maps = std::iter::once(crate_def_map(db, krate))
            .chain(bodies.blocks.iter().map(|&block| block_def_map(db, block)));
        for map in maps {
            for (_, module) in map.modules(db) {
                match module.origin {
                    ModuleOrigin::CrateRoot { definition }
                    | ModuleOrigin::File { definition, .. } => files.push(definition.into()),
                    ModuleOrigin::Inline {
                        definition_tree_id, ..
                    } => {
                        files.push(definition_tree_id.file_id());
                    }
                    ModuleOrigin::BlockExpr { .. } => {}
                }
                files.extend(module.scope.all_macro_calls().map(HirFileId::from));
                for declaration in module.scope.declarations() {
                    if let ModuleDefId::TraitId(id) = declaration {
                        files.extend(
                            id.trait_items(db)
                                .macro_calls
                                .iter()
                                .map(|(_, id)| HirFileId::from(*id)),
                        );
                    }
                }
                for id in module.scope.impls() {
                    files.extend(
                        id.impl_items(db)
                            .macro_calls
                            .iter()
                            .map(|(_, id)| HirFileId::from(*id)),
                    );
                }
            }
        }
        files.sort_unstable_by_key(|file| file.as_id().as_bits());
        files.dedup();
        Self {
            files,
            blocks: bodies.blocks.clone(),
        }
    }

    fn keys(&self, db: &RootDatabase, krate: Crate) -> Vec<salsa::Id> {
        self.files
            .iter()
            .map(|&file| FileItemTreeKey::new(db, file, krate).as_id())
            .chain(
                self.blocks
                    .iter()
                    .map(|&block| BlockItemTreeKey::new(db, block, krate).as_id()),
            )
            .collect()
    }

    fn warm(&self, db: &RootDatabase, krate: Crate) -> Vec<String> {
        self.files
            .iter()
            .map(|&file| file_item_tree(db, file, krate).pretty_print(db, Edition::CURRENT))
            .chain(self.blocks.iter().map(|&block| {
                BlockItemTreeKey::new(db, block, krate)
                    .item_tree(db)
                    .pretty_print(db, Edition::CURRENT)
            }))
            .collect()
    }
}

fn held_trees(db: &mut RootDatabase, keys: &[salsa::Id]) -> u64 {
    let mut held = 0;
    db.values_in_memory_for_inputs(
        keys,
        false,
        true,
        &["file_item_tree_query", "macro_item_tree_query", "block_item_tree_query"],
        &mut |_, count| held += count,
    );
    held
}

fn all_held_trees(db: &mut RootDatabase) -> u64 {
    let mut held = 0;
    db.values_in_memory(
        false,
        true,
        &["file_item_tree_query", "macro_item_tree_query", "block_item_tree_query"],
        &mut |_, count| held += count,
    );
    held
}

#[derive(Clone, Default)]
struct TreeExecutions(Arc<AtomicUsize>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for TreeExecutions {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if matches!(
            attrs.metadata().name(),
            "file_item_tree_query" | "block_item_tree_query"
        ) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[test]
fn composite_item_trees_retire_without_lowering_and_preserve_shared_files() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for count in [1, 4, 16] {
        for restored in [false, true] {
            salsa::set_spill_store(Some(Arc::new(Store::default())));
            let executions = TreeExecutions::default();
            let subscriber = tracing_subscriber::registry().with(executions.clone());
            tracing::subscriber::with_default(subscriber, || {
                let mut fixture = Fixture::build_with_dependency(
                    "extern crate unused; use unused::shared;\n\
                     #[path = \"../1/lib.rs\"] mod file_module;\n\
                     pub mod inline { pub fn inside() {} }\n\
                     macro_rules! empty { () => {} } empty!();\n\
                     macro_rules! make { () => { pub fn generated() {} empty!(); } } make!();\n\
                     macro_rules! associated { () => { fn method() {} } }\n\
                     pub trait Local { associated!(); empty!(); }\n\
                     pub struct LocalType; impl LocalType { associated!(); empty!(); }\n\
                     pub fn outer() { fn inner() {} { fn nested() {} }\n\
                         macro_rules! local { () => { fn generated_local() {} } } local!(); }",
                    count,
                    "pub fn shared() {} #[cfg(variant = \"0\")] pub fn selected() {}",
                );
                fixture.add_dependency();
                let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
                    .iter()
                    .copied()
                    .find(|krate| *krate != fixture.krate && !fixture.contexts.contains(krate))
                    .unwrap();
                let crates: Vec<_> = [fixture.krate, dependency]
                    .into_iter()
                    .chain(fixture.contexts.iter().copied())
                    .collect();
                let bodies: Vec<_> = crates
                    .iter()
                    .map(|&krate| LocalBodies::collect(&fixture.db, krate))
                    .collect();
                let trees: Vec<_> = crates
                    .iter()
                    .zip(&bodies)
                    .map(|(&krate, body)| TreeLocations::collect(&fixture.db, krate, body))
                    .collect();
                let expected: Vec<_> = crates
                    .iter()
                    .zip(&trees)
                    .map(|(&krate, tree)| tree.warm(&fixture.db, krate))
                    .collect();
                assert!(
                    trees[2].files.len() >= 5,
                    "root, shared file, generated and empty expansions"
                );
                assert!(
                    trees[2].blocks.len() >= 2,
                    "body-local and nested block trees"
                );
                if restored {
                    fixture.restore();
                    for ((&krate, body), tree) in crates.iter().zip(&bodies).zip(&trees) {
                        assert_eq!(LocalBodies::collect(&fixture.db, krate), *body);
                        tree.warm(&fixture.db, krate);
                    }
                }
                let keys: Vec<_> = crates
                    .iter()
                    .zip(&trees)
                    .map(|(&krate, tree)| tree.keys(&fixture.db, krate))
                    .collect();
                for ids in &keys {
                    assert_eq!(held_trees(&mut fixture.db, ids), ids.len() as u64);
                }
                assert_eq!(
                    all_held_trees(&mut fixture.db),
                    keys.iter().map(|ids| ids.len() as u64).sum::<u64>(),
                    "every resident item tree in the fixture has an enumerated owner"
                );
                let before = executions.0.load(Ordering::SeqCst);
                for index in 2..crates.len() {
                    for _ in 0..2 {
                        let selected = declared_context_keys(&mut fixture.db, crates[index]);
                        assert!(
                            keys[index].iter().all(|key| selected.contains(key)),
                            "missing tree keys: count={count} restored={restored} index={index}"
                        );
                        for (other, ids) in keys.iter().enumerate() {
                            if other != index {
                                assert!(ids.iter().all(|key| !selected.contains(key)));
                            }
                        }
                        fixture.db.values_in_memory_for_inputs(
                            &selected,
                            true,
                            false,
                            &[],
                            &mut |_, _| {},
                        );
                        fixture.db.spill_persisted_for_inputs(&selected);
                        assert_eq!(held_trees(&mut fixture.db, &keys[index]), 0);
                        assert_eq!(
                            executions.0.load(Ordering::SeqCst),
                            before,
                            "selection and repeated retirement must not lower trees"
                        );
                    }
                    for (other, ids) in keys.iter().enumerate() {
                        let retained = other < 2 || other > index;
                        assert_eq!(
                            held_trees(&mut fixture.db, ids),
                            if retained { ids.len() as u64 } else { 0 }
                        );
                    }
                    let remaining: u64 = keys
                        .iter()
                        .enumerate()
                        .filter(|(other, _)| *other < 2 || *other > index)
                        .map(|(_, ids)| ids.len() as u64)
                        .sum();
                    assert_eq!(all_held_trees(&mut fixture.db), remaining);
                }
                for (index, (&krate, tree)) in crates.iter().zip(&trees).enumerate() {
                    assert_eq!(tree.warm(&fixture.db, krate), expected[index]);
                    assert_eq!(
                        held_trees(&mut fixture.db, &keys[index]),
                        keys[index].len() as u64
                    );
                }
            });
        }
    }
}

#[test]
fn restored_item_tree_selection_does_not_lower_missing_values() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let mut fixture = Fixture::build(
        "macro_rules! empty { () => {} } empty!(); pub mod inline { pub fn inside() {} }",
        1,
    );
    let context = fixture.contexts[0];
    let bodies = LocalBodies::collect(&fixture.db, context);
    let trees = TreeLocations::collect(&fixture.db, context, &bodies);
    assert!(trees.files.len() >= 2);
    trees.warm(&fixture.db, context);
    fixture.restore();
    let executions = TreeExecutions::default();
    let subscriber = tracing_subscriber::registry().with(executions.clone());
    tracing::subscriber::with_default(subscriber, || {
        for _ in 0..2 {
            let selected = declared_context_keys(&mut fixture.db, context);
            let keys = trees.keys(&fixture.db, context);
            assert!(keys.iter().all(|key| selected.contains(key)));
            assert_eq!(held_trees(&mut fixture.db, &keys), 0);
            assert_eq!(executions.0.load(Ordering::SeqCst), 0);
        }
        let before = trees.warm(&fixture.db, context);
        let selected = declared_context_keys(&mut fixture.db, context);
        fixture
            .db
            .values_in_memory_for_inputs(&selected, true, false, &[], &mut |_, _| {});
        assert_eq!(trees.warm(&fixture.db, context), before);
    });
    let file = context.root_file_id(&fixture.db);
    let mut change = FileChange::default();
    change.change_file(
        file.file_id(&fixture.db),
        Some("pub fn replacement() {}".into()),
    );
    change.apply(&mut fixture.db);
    let current = file_item_tree(&fixture.db, file.into(), context)
        .pretty_print(&fixture.db, Edition::CURRENT);
    assert!(current.contains("replacement"));
    let selected = declared_context_keys(&mut fixture.db, context);
    let root_key = FileItemTreeKey::new(&fixture.db, HirFileId::from(file), context).as_id();
    assert!(selected.contains(&root_key));
    fixture
        .db
        .values_in_memory_for_inputs(&selected, true, false, &[], &mut |_, _| {});
    assert_eq!(held_trees(&mut fixture.db, &[root_key]), 0);
    assert_eq!(
        file_item_tree(&fixture.db, file.into(), context)
            .pretty_print(&fixture.db, Edition::CURRENT),
        current
    );
}

#[test]
fn body_local_declarations_retire_real_bodies_through_current_block_maps() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for count in [1, 4, 16] {
        let mut source = String::from(
            "extern crate unused; use unused::shared;\n\
             pub fn outer() {\n\
                 fn inner() { { fn deepest() {} deepest(); } }\n\
                 const LOCAL: usize = { fn from_const() {} 1 };\n\
                 static STATIC: usize = { fn from_static() {} 2 };\n\
                 trait Local { fn defaulted() { fn from_method() {} } }\n\
                 struct LocalType;\n\
                 impl LocalType { fn inherent() { fn inside_impl() {} } }\n\
                 impl Local for LocalType {}\n\
                 enum LocalEnum { A = { fn from_variant() {} 1 } }\n\
                 macro_rules! make { () => { fn generated() {} } } make!();\n\
                 { fn nested() {} }\n",
        );
        for variant in 0..count {
            source.push_str(&format!(
                "#[cfg(variant = \"{variant}\")] fn selected() {{ fn inside_cfg() {{}} }}\n"
            ));
        }
        source.push_str("inner(); }");
        for restored in [false, true] {
            salsa::set_spill_store(Some(Arc::new(Store::default())));
            let executions = LocalExecutions::default();
            let subscriber = tracing_subscriber::registry().with(executions.clone());
            tracing::subscriber::with_default(subscriber, || {
                let mut fixture = Fixture::build(&source, count);
                fixture.add_dependency();
                let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
                    .iter()
                    .copied()
                    .find(|krate| *krate != fixture.krate && !fixture.contexts.contains(krate))
                    .unwrap();
                let ordinary = LocalBodies::collect(&fixture.db, fixture.krate);
                let shared = LocalBodies::collect(&fixture.db, dependency);
                let locals: Vec<_> = fixture
                    .contexts
                    .iter()
                    .map(|&krate| LocalBodies::collect(&fixture.db, krate))
                    .collect();
                assert_eq!(ordinary.bodies.len(), 15);
                assert_eq!(shared.bodies.len(), 1);
                assert!(locals.iter().all(|facts| facts.bodies.len() == 17));
                assert!(locals.iter().all(|facts| facts.macros.len() == 1));
                if restored {
                    fixture.restore();
                    for (index, &krate) in fixture.contexts.iter().enumerate() {
                        assert_eq!(LocalBodies::collect(&fixture.db, krate), locals[index]);
                    }
                    assert_eq!(LocalBodies::collect(&fixture.db, fixture.krate), ordinary);
                    assert_eq!(LocalBodies::collect(&fixture.db, dependency), shared);
                }
                let ordinary_values = ordinary.warm(&fixture.db);
                let shared_values = shared.warm(&fixture.db);
                let values: Vec<_> = locals.iter().map(|facts| facts.warm(&fixture.db)).collect();
                warm_macros(&fixture.db, &ordinary.macros);
                for facts in &locals {
                    warm_macros(&fixture.db, &facts.macros);
                    assert_eq!(held_expanders(&mut fixture.db, &facts.macros), 1);
                }
                for (index, facts) in locals.iter().enumerate() {
                    let blocks: Vec<_> = facts.blocks.iter().map(AsId::as_id).collect();
                    fixture.db.spill_persisted_for_inputs(&blocks);
                    assert_eq!(
                        fixture.db.cached_query_keys(&blocks, &["block_def_map"]),
                        blocks,
                        "current block maps before retirement: count={count} restored={restored} context={index}"
                    );
                    let bodies: Vec<_> = facts.bodies.iter().map(AsId::as_id).collect();
                    let outputs = fixture.db.tracked_output_keys(&bodies);
                    assert!(
                        blocks.iter().all(|id| outputs.contains(id)),
                        "body output records before retirement: count={count} restored={restored} context={index}"
                    );
                }
                let collected_blocks = executions.blocks.load(Ordering::SeqCst);
                let collected_bodies = executions.bodies.load(Ordering::SeqCst);
                assert!(collected_blocks > count);
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    for retirement in 0..2 {
                        let keys = declared_context_keys(&mut fixture.db, krate);
                        assert!(
                            locals[index]
                                .bodies
                                .iter()
                                .all(|id| keys.contains(&id.as_id())),
                            "count={count} restored={restored} context={index} retirement={retirement}; missing {:?}",
                            locals[index]
                                .bodies
                                .iter()
                                .filter(|id| !keys.contains(&id.as_id()))
                                .collect::<Vec<_>>()
                        );
                        assert!(
                            locals[index]
                                .blocks
                                .iter()
                                .all(|id| keys.contains(&id.as_id()))
                        );
                        assert!(
                            locals[index]
                                .macros
                                .iter()
                                .all(|id| keys.contains(&id.as_id()))
                        );
                        assert!(
                            expander_keys(&fixture.db, &locals[index].macros)
                                .iter()
                                .all(|key| keys.contains(key))
                        );
                        assert!(
                            expander_keys(&fixture.db, &ordinary.macros)
                                .iter()
                                .all(|key| !keys.contains(key))
                        );
                        assert!(
                            ordinary
                                .bodies
                                .iter()
                                .chain(&shared.bodies)
                                .all(|id| !keys.contains(&id.as_id()))
                        );
                        fixture.db.values_in_memory_for_inputs(
                            &keys,
                            true,
                            false,
                            &[],
                            &mut |_, _| {},
                        );
                        fixture.db.spill_persisted_for_inputs(&keys);
                        assert_eq!(locals[index].held(&mut fixture.db), 0);
                        assert_eq!(held_expanders(&mut fixture.db, &locals[index].macros), 0);
                        assert_eq!(held_expanders(&mut fixture.db, &ordinary.macros), 1);
                        let mut held_blocks = 0;
                        fixture.db.values_in_memory_for_inputs(
                            &keys,
                            false,
                            true,
                            &["block_def_map"],
                            &mut |_, count| held_blocks += count,
                        );
                        assert_eq!(held_blocks, 0);
                        assert_eq!(executions.blocks.load(Ordering::SeqCst), collected_blocks);
                        assert_eq!(executions.bodies.load(Ordering::SeqCst), collected_bodies);
                    }
                    for (other, bodies) in values.iter().enumerate() {
                        assert!(bodies.iter().all(|body| {
                            (triomphe::Arc::strong_count(body) > 1) == (other > index)
                        }));
                        assert_eq!(
                            locals[other].held(&mut fixture.db),
                            if other > index { 34 } else { 0 }
                        );
                        assert_eq!(
                            held_expanders(&mut fixture.db, &locals[other].macros),
                            u64::from(other > index)
                        );
                    }
                    assert!(
                        ordinary_values
                            .iter()
                            .chain(&shared_values)
                            .all(|body| triomphe::Arc::strong_count(body) > 1)
                    );
                    assert_eq!(ordinary.held(&mut fixture.db), 30);
                    assert_eq!(shared.held(&mut fixture.db), 2);
                }
                for (index, &krate) in fixture.contexts.iter().enumerate() {
                    assert_eq!(LocalBodies::collect(&fixture.db, krate), locals[index]);
                    locals[index].warm(&fixture.db);
                    assert_eq!(locals[index].held(&mut fixture.db), 34);
                    warm_macros(&fixture.db, &locals[index].macros);
                    assert_eq!(held_expanders(&mut fixture.db, &locals[index].macros), 1);
                }
                assert_eq!(executions.blocks.load(Ordering::SeqCst), collected_blocks);
            });
        }
    }
}

#[test]
fn body_local_selection_skips_untouched_and_stale_owners() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        salsa::set_spill_store(Some(Arc::new(Store::default())));
        let executions = LocalExecutions::default();
        let subscriber = tracing_subscriber::registry().with(executions.clone());
        tracing::subscriber::with_default(subscriber, || {
            let mut fixture = Fixture::build("pub fn outer() { fn original() {} }", 1);
            let context = fixture.contexts[0];
            crate_def_map(&fixture.db, context);
            if restored {
                fixture.restore();
            }
            declared_context_keys(&mut fixture.db, context);
            assert_eq!(executions.blocks.load(Ordering::SeqCst), 0);
            assert_eq!(executions.bodies.load(Ordering::SeqCst), 0);
            let previous = LocalBodies::collect(&fixture.db, context);
            let outer: DefWithBodyId = declared_functions(&fixture.db, context)[0].into();
            assert_eq!(previous.bodies.len(), 2);
            assert_eq!(previous.blocks.len(), 1);
            let collected_blocks = executions.blocks.load(Ordering::SeqCst);
            let collected_bodies = executions.bodies.load(Ordering::SeqCst);
            let mut change = FileChange::default();
            change.change_file(
                FileId::from_raw(2),
                Some("pub fn outer() { fn replacement() {} }".into()),
            );
            change.apply(&mut fixture.db);
            let keys = declared_context_keys(&mut fixture.db, context);
            assert_eq!(executions.blocks.load(Ordering::SeqCst), collected_blocks);
            assert_eq!(executions.bodies.load(Ordering::SeqCst), collected_bodies);
            // The outer location can survive an edit, but its stale local list is skipped.
            assert!(
                previous
                    .bodies
                    .iter()
                    .filter(|&&id| id != outer)
                    .all(|id| !keys.contains(&id.as_id()))
            );
            let current = LocalBodies::collect(&fixture.db, context);
            assert_ne!(previous, current);
            assert_eq!(current.bodies.len(), 2);
            let values = current.warm(&fixture.db);
            let collected_blocks = executions.blocks.load(Ordering::SeqCst);
            let collected_bodies = executions.bodies.load(Ordering::SeqCst);
            let keys = declared_context_keys(&mut fixture.db, context);
            assert!(current.bodies.iter().all(|id| keys.contains(&id.as_id())));
            fixture
                .db
                .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
            fixture.db.spill_persisted_for_inputs(&keys);
            assert_eq!(current.held(&mut fixture.db), 0);
            assert!(
                values
                    .iter()
                    .all(|body| triomphe::Arc::strong_count(body) == 1)
            );
            assert_eq!(executions.blocks.load(Ordering::SeqCst), collected_blocks);
            assert_eq!(executions.bodies.load(Ordering::SeqCst), collected_bodies);
        });
    }
}

#[test]
fn restored_body_local_selection_does_not_rebuild_missing_producers() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let executions = LocalExecutions::default();
    let subscriber = tracing_subscriber::registry().with(executions.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut fixture = Fixture::build("pub fn outer() { fn inner() {} }", 1);
        let context = fixture.contexts[0];
        let previous = LocalBodies::collect(&fixture.db, context);
        let outer: DefWithBodyId = declared_functions(&fixture.db, context)[0].into();
        assert_eq!(previous.bodies.len(), 2);
        assert_eq!(previous.blocks.len(), 1);
        fixture.restore();
        let block_keys: Vec<_> = previous.blocks.iter().map(AsId::as_id).collect();
        assert_eq!(
            fixture
                .db
                .cached_query_keys(&block_keys, &["block_def_map"]),
            block_keys
        );
        let collected_blocks = executions.blocks.load(Ordering::SeqCst);
        let collected_bodies = executions.bodies.load(Ordering::SeqCst);
        let keys = declared_context_keys(&mut fixture.db, context);
        assert!(
            previous
                .bodies
                .iter()
                .filter(|&&id| id != outer)
                .all(|id| !keys.contains(&id.as_id()))
        );
        assert!(
            block_keys.iter().all(|id| !keys.contains(id)),
            "persisted maps alone do not recover missing non-persisted producer records"
        );
        assert_eq!(executions.blocks.load(Ordering::SeqCst), collected_blocks);
        assert_eq!(executions.bodies.load(Ordering::SeqCst), collected_bodies);
        assert_eq!(LocalBodies::collect(&fixture.db, context), previous);
        let collected_bodies = executions.bodies.load(Ordering::SeqCst);
        let keys = declared_context_keys(&mut fixture.db, context);
        assert!(previous.bodies.iter().all(|id| keys.contains(&id.as_id())));
        assert_eq!(executions.blocks.load(Ordering::SeqCst), collected_blocks);
        assert_eq!(executions.bodies.load(Ordering::SeqCst), collected_bodies);
    });
}

#[test]
fn declared_location_selection_follows_the_current_map_after_an_edit() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        salsa::set_spill_store(Some(Arc::new(Store::default())));
        let mut fixture = Fixture::build(
            "extern crate unused; use unused::shared; pub fn original() {}",
            1,
        );
        fixture.add_dependency();
        let context = fixture.contexts[0];
        let previous = declared_functions(&fixture.db, context);
        assert_eq!(previous.len(), 1);
        warm_items(&fixture.db, &previous);
        if restored {
            fixture.restore();
        }
        let ordinary = declared_functions(&fixture.db, fixture.krate);
        let ordinary_markers = warm_items(&fixture.db, &ordinary);
        let mut change = FileChange::default();
        change.change_file(
            FileId::from_raw(2),
            Some("extern crate unused; use unused::shared; pub fn replacement() {}".into()),
        );
        change.apply(&mut fixture.db);
        let current = declared_functions(&fixture.db, context);
        assert_eq!(current.len(), 1);
        assert_ne!(current, previous);
        let markers = warm_items(&fixture.db, &current);
        let keys = declared_context_keys(&mut fixture.db, context);
        assert!(current.iter().all(|id| keys.contains(&id.as_id())));
        assert!(
            previous
                .iter()
                .chain(&ordinary)
                .all(|id| !keys.contains(&id.as_id()))
        );
        fixture
            .db
            .values_in_memory_for_inputs(&keys, true, false, &[], &mut |_, _| {});
        fixture.db.spill_persisted_for_inputs(&keys);
        assert_eq!(held_item_values(&mut fixture.db, &current), 0);
        assert!(markers.iter().all(|marker| marker.strong_count() == 0));
        assert!(
            ordinary_markers
                .iter()
                .all(|marker| marker.strong_count() > 0)
        );
        assert_eq!(declared_functions(&fixture.db, context), current);
        warm_items(&fixture.db, &current);
        assert_eq!(held_item_values(&mut fixture.db, &current), 2);
    }
}

#[test]
fn an_unused_dependency_backdates_external_reads_and_public_edits_reach_them() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        for spilled in [false, true] {
            salsa::set_spill_store(Some(Arc::new(Store::default())));
            let mut fixture = Fixture::new();
            let items = external_items(&fixture.db, fixture.krate);
            assert_eq!(items, 2);
            let modules = fixture.modules();
            let fingerprint = def_map_fingerprint(&fixture.db, fixture.krate);
            assert_eq!(fixture.dependencies(), 0);
            if restored {
                fixture.restore();
                // Warm the non-persisted projections before testing incremental backdating.
                fixture.dependencies();
                assert_eq!(external_items(&fixture.db, fixture.krate), items);
            }
            if spilled {
                fixture.db.spill_persisted();
            }
            let before = EXTERNAL_READS.load(Ordering::SeqCst);
            fixture.add_dependency();
            assert_eq!(fixture.dependencies(), 1, "the local prelude changed");
            assert_ne!(def_map_fingerprint(&fixture.db, fixture.krate), fingerprint);
            assert_eq!(external_items(&fixture.db, fixture.krate), items);
            assert_eq!(
                EXTERNAL_READS.load(Ordering::SeqCst),
                before,
                "restored={restored}, spilled={spilled}"
            );
            assert_eq!(fixture.modules(), modules);

            fixture.edit("pub mod nested { pub fn original() {} pub fn added() {} }");
            assert_eq!(external_items(&fixture.db, fixture.krate), items + 1);
            assert_eq!(EXTERNAL_READS.load(Ordering::SeqCst), before + 1);
            assert_eq!(fixture.modules(), modules);
        }
    }
}

#[test]
fn spilled_maps_reenter_without_collection_and_keep_module_identity() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let executions = MapExecutions::default();
    let subscriber = tracing_subscriber::registry().with(executions.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut fixture = Fixture::new();
        let modules = fixture.modules();
        let fingerprint = def_map_fingerprint(&fixture.db, fixture.krate);
        ra_ap_hir_def::lang_item::lang_items(&fixture.db, fixture.krate);
        let mut projections = HashMap::new();
        fixture.db.values_in_memory(
            false,
            false,
            &["external_def_map", "local_def_map"],
            &mut |name, count| {
                projections.insert(name, count);
            },
        );
        assert_eq!(projections.get("external_def_map"), Some(&1));
        assert_eq!(projections.get("local_def_map"), Some(&1));
        assert_eq!(executions.0.load(Ordering::SeqCst), 1);
        for round in 0..2 {
            // What a map made and is not saved is dropped and made again when it is read. After the first round the
            // projections of the map are saved too, so what reentry reads back is what was saved and none is regenerable.
            let dropped = fixture.db.drop_regenerable_values();
            if round == 0 {
                assert!(dropped > 0, "what is regenerable is dropped before the spill");
            }
            let report = fixture.db.spill_persisted();
            if round == 0 {
                let owner = report
                    .by_query
                    .iter()
                    .find(|row| row.query == "crate_local_def_map")
                    .unwrap();
                assert_eq!(owner.values, 1);
                assert!(owner.bytes > 0);
            } else {
                assert!(
                    report.dropped_again > 0,
                    "decoded owners can be released again"
                );
            }
            // The projections of a map are persisted, so what is spilled holds them as it holds the owner.
            for projection in ["external_def_map", "local_def_map"].into_iter().filter(|_| round == 0) {
                assert!(
                    report.by_query.iter().any(|row| row.query == projection),
                    "round {round}: {projection} in {:?}",
                    report.by_query.iter().map(|row| (row.query, row.values)).collect::<Vec<_>>()
                );
            }
            let mut held = 0;
            fixture.db.values_in_memory(
                false,
                true,
                &["crate_local_def_map", "external_def_map", "local_def_map"],
                &mut |_, count| held += count,
            );
            assert_eq!(
                held, 0,
                "owner and projection memos have no resident values"
            );
            assert_eq!(fixture.modules(), modules);
            assert_eq!(def_map_fingerprint(&fixture.db, fixture.krate), fingerprint);
            assert_eq!(
                executions.0.load(Ordering::SeqCst),
                1,
                "decoded, not collected"
            );
        }
    });
}

#[test]
fn retiring_one_crate_preserves_dependency_maps_and_reenters_without_collection() {
    let _fixture = FIXTURE.lock().unwrap();
    let _reset = ResetStore;
    for restored in [false, true] {
        salsa::set_spill_store(Some(Arc::new(Store::default())));
        let executions = MapExecutions::default();
        let subscriber = tracing_subscriber::registry().with(executions.clone());
        tracing::subscriber::with_default(subscriber, || {
            let mut fixture = Fixture::new();
            fixture.add_dependency();
            let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
                .iter()
                .copied()
                .find(|krate| *krate != fixture.krate)
                .unwrap();
            external_items(&fixture.db, dependency);
            ra_ap_hir_def::lang_item::lang_items(&fixture.db, dependency);
            let modules = fixture.modules();
            let fingerprint = def_map_fingerprint(&fixture.db, fixture.krate);
            ra_ap_hir_def::lang_item::lang_items(&fixture.db, fixture.krate);
            let dependency_modules: Vec<_> = crate_def_map(&fixture.db, dependency)
                .modules(&fixture.db)
                .map(|(id, _)| id)
                .collect();
            for &module in modules.iter().chain(&dependency_modules) {
                native_module_payload(&fixture.db, module);
            }
            if restored {
                fixture.restore();
                for krate in [fixture.krate, dependency] {
                    external_items(&fixture.db, krate);
                    ra_ap_hir_def::lang_item::lang_items(&fixture.db, krate);
                }
                assert_eq!(fixture.modules(), modules, "the restored map has the modules the saved one had");
                // Persisted payloads restore as encoded bytes. Warm both sides so the
                // retirement check below compares decoded resident values.
                for &module in modules.iter().chain(&dependency_modules) {
                    native_module_payload(&fixture.db, module);
                }
            }
            // The maps a crate holds decoded, by name: what a read warmed and no more.
            let held_maps = |db: &mut RootDatabase, krate: Crate| {
                let mut held = std::collections::BTreeSet::new();
                db.values_in_memory_for_inputs(
                    &[krate.as_id()],
                    false,
                    true,
                    &["crate_local_def_map", "external_def_map", "local_def_map"],
                    &mut |name, count| {
                        if count > 0 {
                            held.insert(name);
                        }
                    },
                );
                held
            };
            // Cold reads warm all three maps. A restored run reads lang_items from its saved value and
            // decodes the one projection that the read goes through, not the owner and not the local projection.
            let shared_held: std::collections::BTreeSet<&str> = if restored {
                ["external_def_map"].into()
            } else {
                ["crate_local_def_map", "external_def_map", "local_def_map"].into()
            };
            assert_eq!(held_maps(&mut fixture.db, fixture.krate), shared_held);
            assert_eq!(held_maps(&mut fixture.db, dependency), shared_held);
            assert_eq!(executions.0.load(Ordering::SeqCst), 2);
            for _ in 0..2 {
                // A module's id is interned and never deleted, so the crate's map no longer makes it as a tracked output: the crate's modules are named beside what it does make.
                let mut inputs = fixture.db.tracked_output_keys(&[fixture.krate.as_id()]);
                inputs.extend(modules.iter().map(|module| module.as_id()));
                for module in &dependency_modules {
                    assert!(!inputs.contains(&module.as_id()));
                }
                fixture
                    .db
                    .values_in_memory_for_inputs(&inputs, true, false, &[], &mut |_, _| {});
                let report = fixture.db.spill_persisted_for_inputs(&inputs);
                assert!(report.written + report.dropped_again > 0);
                assert!(held_maps(&mut fixture.db, fixture.krate).is_empty());
                assert_eq!(held_maps(&mut fixture.db, dependency), shared_held);
                for (expected, modules) in [(0, &modules), (1, &dependency_modules)] {
                    for module in modules {
                        let mut held = 0;
                        fixture.db.values_in_memory_for_inputs(
                            &[module.as_id()],
                            false,
                            true,
                            &["native_module_payload"],
                            &mut |_, count| held += count,
                        );
                        assert_eq!(held, expected);
                    }
                }
                let reads = EXTERNAL_READS.load(Ordering::SeqCst);
                external_items(&fixture.db, dependency);
                assert_eq!(EXTERNAL_READS.load(Ordering::SeqCst), reads);
                assert_eq!(fixture.modules(), modules);
                assert_eq!(def_map_fingerprint(&fixture.db, fixture.krate), fingerprint);
                ra_ap_hir_def::lang_item::lang_items(&fixture.db, fixture.krate);
                for &module in &modules {
                    let expected = u8::from(
                        module
                            .containing_module_inside_def_map(&fixture.db)
                            .is_some(),
                    );
                    assert_eq!(
                        native_module_payload(&fixture.db, module),
                        &vec![expected; 4096]
                    );
                }
                assert_eq!(executions.0.load(Ordering::SeqCst), 2);
            }
        });
    }
}

#[test]
fn restored_cutoffs_reuse_body_edits_and_invalidate_public_edits() {
    let _fixture = FIXTURE.lock().unwrap();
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

/// Build the real composite MIR query directly, outside any tracked producer.
fn instantiated_mir(
    db: &RootDatabase,
    function: FunctionId,
    types: &[ra_ap_hir_ty::next_solver::StoredTy],
    environment_crate: Crate,
) -> String {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::display::DisplayTarget;
    use ra_ap_hir_ty::next_solver::{GenericArg, GenericArgs, ParamEnv};
    let args = GenericArgs::new_from_iter(types.iter().map(|ty| GenericArg::from(ty.as_ref())));
    let environment = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: ParamEnv::empty(),
        krate: environment_crate,
    };
    db.monomorphized_mir_body(function.into(), args.store(), environment.store())
        .unwrap()
        .pretty_print(db, DisplayTarget::from_crate(db, environment_crate))
}

fn fixture_adt(db: &RootDatabase, krate: Crate) -> ra_ap_hir_ty::next_solver::StoredTy {
    use ra_ap_hir_ty::next_solver::{DbInterner, GenericArgs, Ty};
    let adt = crate_def_map(db, krate)
        .modules(db)
        .flat_map(|(_, module)| module.scope.declarations())
        .find_map(|def| match def {
            ModuleDefId::AdtId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    Ty::new_adt(DbInterner::new_no_crate(db), adt, GenericArgs::empty()).store()
}

#[test]
fn shared_generic_mir_with_local_arguments_retires_and_reenters_equivalently() {
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build_with_dependency(
        "pub struct Local;",
        2,
        "pub struct Shared; pub fn identity<T>(value: T) -> T { value }",
    );
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let function = declared_functions(&fixture.db, shared)[0];
    let [left, right] = fixture.contexts.as_slice() else {
        panic!("two roots")
    };
    let (left, right) = (*left, *right);
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    let local_type = fixture_adt(&fixture.db, left);
    let other_type = fixture_adt(&fixture.db, right);
    let shared_type = fixture_adt(&fixture.db, shared);
    let expected = instantiated_mir(
        &fixture.db,
        function,
        std::slice::from_ref(&local_type),
        shared,
    );
    // A second substitution, with a repeated nested local identity in the DAG.
    let nested = {
        use ra_ap_hir_ty::next_solver::{DbInterner, Ty, TyKind, Tys};
        Ty::new(
            DbInterner::new_no_crate(&fixture.db),
            TyKind::Tuple(Tys::new_from_slice(&[
                local_type.as_ref(),
                local_type.as_ref(),
            ])),
        )
        .store()
    };
    instantiated_mir(&fixture.db, function, &[nested], shared);
    instantiated_mir(&fixture.db, function, &[other_type], shared);
    let shared_mir = instantiated_mir(
        &fixture.db,
        function,
        std::slice::from_ref(&shared_type),
        shared,
    );
    // The span map of each ordinary file read is classified too: `real_span_map` has an ownership
    // policy, so its memo counts as shared, and as owned or unclassified for a context's copy.
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (stats.memberships, stats.shared, stats.unclassified),
        (3, 4, 0)
    );
    // Cache hits do not create memberships.
    assert_eq!(
        instantiated_mir(
            &fixture.db,
            function,
            std::slice::from_ref(&local_type),
            shared
        ),
        expected
    );
    assert_eq!(salsa::owner_index_stats(&mut fixture.db), stats);
    let revision = salsa::plumbing::ZalsaDatabase::zalsa(&fixture.db).current_revision();
    let report = salsa::retire_owned_values(&mut fixture.db, &[left.as_id()]);
    assert_eq!(
        (
            report.visited,
            report.selected,
            report.released,
            report.unclassified
        ),
        (2, 2, 2, 0)
    );
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).memberships, 1);
    assert_eq!(
        instantiated_mir(&fixture.db, function, &[shared_type], shared),
        shared_mir
    );
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id()]);
    assert_eq!(
        salsa::plumbing::ZalsaDatabase::zalsa(&fixture.db).current_revision(),
        revision
    );
    assert_eq!(
        instantiated_mir(&fixture.db, function, &[local_type], shared),
        expected
    );
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[left.as_id()]).released,
        1
    );
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[right.as_id()]).released,
        1
    );
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (
            stats.buckets,
            stats.capacity,
            stats.memberships,
            stats.shared
        ),
        (0, 0, 0, 4)
    );
}

#[test]
fn mir_environment_and_substitution_protect_both_contexts() {
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build_with_dependency(
        "pub struct Local;",
        2,
        "pub fn identity<T>(value: T) -> T { value }",
    );
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let function = declared_functions(&fixture.db, shared)[0];
    let (left, right) = (fixture.contexts[0], fixture.contexts[1]);
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    let local = fixture_adt(&fixture.db, left);
    instantiated_mir(&fixture.db, function, &[local], right);
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).memberships, 2);
    let report = salsa::retire_owned_values(&mut fixture.db, &[left.as_id()]);
    assert_eq!(
        (report.selected, report.protected, report.released),
        (1, 1, 0)
    );
    let report = salsa::retire_owned_values(&mut fixture.db, &[right.as_id()]);
    assert_eq!(
        (report.selected, report.protected, report.released),
        (1, 0, 1)
    );
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).capacity, 0);
}

#[test]
fn mir_parameter_environment_walks_local_trait_identity_with_shared_types() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{GenericArg, GenericArgs};
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build_with_dependency(
        "pub trait LocalTrait {} impl LocalTrait for unused::Shared {} pub fn bounds() where unused::Shared: LocalTrait {}",
        1,
        "pub struct Shared; pub fn identity<T>(value: T) -> T { value }",
    );
    fixture.add_dependency();
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let function = declared_functions(&fixture.db, shared)[0];
    let root = fixture.contexts[0];
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let shared_type = fixture_adt(&fixture.db, shared);
    let bounds = declared_functions(&fixture.db, root)[0];
    let environment = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: fixture.db.trait_environment(bounds.into()),
        krate: shared,
    };
    assert!(!environment.param_env.clauses().is_empty());
    let args = GenericArgs::new_from_slice(&[GenericArg::from(shared_type.as_ref())]);
    assert!(
        fixture
            .db
            .monomorphized_mir_body(function.into(), args.store(), environment.store())
            .is_ok()
    );
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!((stats.memberships, stats.unclassified), (1, 0));
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        1
    );
}

#[test]
fn combined_owner_policies_survive_restore_edit_and_reentry() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{GenericArgs, ParamEnv, TyKind};
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build_with_dependency(
        "pub struct Local;",
        1,
        "pub fn identity<T>(value: T) -> T { value }",
    );
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let function = declared_functions(&fixture.db, shared)[0];
    let root = fixture.contexts[0];
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let local = fixture_adt(&fixture.db, root);
    let TyKind::Adt(adt, _) = local.as_ref().kind() else {
        panic!("ADT")
    };
    let adt = adt.def_id();
    let environment = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: ParamEnv::empty(),
        krate: shared,
    }
    .store();
    let warm = |db: &RootDatabase| {
        let mir = instantiated_mir(db, function, std::slice::from_ref(&local), shared);
        assert!(db.layout_of_ty(local.clone(), environment.clone()).is_err());
        assert!(
            db.layout_of_adt(adt, GenericArgs::empty().store(), environment.clone())
                .is_err()
        );
        mir
    };
    let original = warm(&fixture.db);
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        3
    );
    fixture.restore();
    assert_eq!(warm(&fixture.db), original);
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).memberships, 3);
    let mut change = FileChange::default();
    change.change_file(
        FileId::from_raw(1),
        Some("pub fn identity<T>(value: T) -> T { loop {} }".to_owned()),
    );
    change.apply(&mut fixture.db);
    let edited = warm(&fixture.db);
    assert_ne!(edited, original);
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).memberships, 3);
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        3
    );
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    assert_eq!(warm(&fixture.db), edited);
}

#[test]
fn early_mir_errors_have_the_same_argument_ownership_policy() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{GenericArgs, ParamEnv};
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build("pub fn missing();", 1);
    let root = fixture.contexts[0];
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let function = declared_functions(&fixture.db, root)[0];
    let env = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: ParamEnv::empty(),
        krate: root,
    };
    assert!(
        fixture
            .db
            .monomorphized_mir_body(function.into(), GenericArgs::empty().store(), env.store())
            .is_err()
    );
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!((stats.memberships, stats.unclassified), (1, 0));
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        1
    );
}

#[test]
fn layout_owners_walk_type_const_and_region_parameters_before_early_errors() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{DbInterner, GenericArgs, ParamEnv, TyKind};
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build_with_dependency(
        "pub fn parameters<'a, T: 'a, const N: usize>(value: &'a T) where 'a: 'a {}",
        1,
        "pub struct Shared;",
    );
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let root = fixture.contexts[0];
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let function = declared_functions(&fixture.db, root)[0];
    let shared_type = fixture_adt(&fixture.db, shared);
    let TyKind::Adt(adt, _) = shared_type.as_ref().kind() else {
        panic!("ADT")
    };
    let adt = adt.def_id();
    let environment = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: ParamEnv::empty(),
        krate: shared,
    }
    .store();
    let arguments =
        GenericArgs::identity_for_item(DbInterner::new_no_crate(&fixture.db), function.into());
    assert_eq!(arguments.len(), 3);
    for argument in arguments.as_slice() {
        assert!(
            fixture
                .db
                .layout_of_adt(
                    adt,
                    GenericArgs::new_from_slice(&[*argument]).store(),
                    environment.clone()
                )
                .is_err()
        );
    }
    assert!(
        fixture
            .db
            .layout_of_adt(adt, GenericArgs::empty().store(), environment.clone())
            .is_err()
    );
    assert!(fixture.db.layout_of_ty(shared_type, environment).is_err());
    // The span map of each ordinary file read is classified too: `real_span_map` has an ownership
    // policy, so its memo counts as shared, and as owned or unclassified for a context's copy.
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (stats.memberships, stats.shared, stats.unclassified),
        (3, 4, 0)
    );
    let retired = salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]);
    assert_eq!((retired.visited, retired.released), (3, 3));
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!((stats.memberships, stats.capacity, stats.shared), (0, 0, 4));
}

#[test]
fn type_layout_walks_nested_unevaluated_constants_and_protects_both_roots() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{
        Const, ConstKind, DbInterner, GenericArgs, ParamEnv, Ty, TyKind, UnevaluatedConst,
    };
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build("pub const LENGTH: usize = 2;", 2);
    let (left, right) = (fixture.contexts[0], fixture.contexts[1]);
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    let constant = crate_def_map(&fixture.db, left)
        .modules(&fixture.db)
        .flat_map(|(_, module)| module.scope.declarations())
        .find_map(|id| match id {
            ModuleDefId::ConstId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let shared_type = fixture_adt(&fixture.db, shared);
    let array = {
        let interner = DbInterner::new_no_crate(&fixture.db);
        let length = Const::new(
            interner,
            ConstKind::Unevaluated(UnevaluatedConst {
                def: ra_ap_hir_ty::db::GeneralConstId::ConstId(constant).into(),
                args: GenericArgs::empty(),
            }),
        );
        Ty::new(interner, TyKind::Array(shared_type.as_ref(), length)).store()
    };
    let env = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: ParamEnv::empty(),
        krate: right,
    }
    .store();
    assert!(fixture.db.layout_of_ty(array.clone(), env.clone()).is_err());
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).memberships, 2);
    let left_report = salsa::retire_owned_values(&mut fixture.db, &[left.as_id()]);
    assert_eq!(
        (
            left_report.visited,
            left_report.protected,
            left_report.released
        ),
        (1, 1, 0)
    );
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[right.as_id()]).released,
        1
    );
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    assert!(fixture.db.layout_of_ty(array, env).is_err());
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[left.as_id(), right.as_id()]).released,
        1
    );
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
fn const_evaluation_retires_local_substitutions_and_optional_environments() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{GenericArg, GenericArgs, ParamEnv};
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture =
        Fixture::build_with_dependency("pub struct Local;", 2, "pub const VALUE: u8 = 7;");
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    enable_fixture_target(&mut fixture.db, shared);
    for root in fixture.contexts.clone() {
        enable_fixture_target(&mut fixture.db, root);
    }
    let (left, right) = (fixture.contexts[0], fixture.contexts[1]);
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    let constant = crate_def_map(&fixture.db, shared)
        .modules(&fixture.db)
        .flat_map(|(_, module)| module.scope.declarations())
        .find_map(|id| match id {
            ModuleDefId::ConstId(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let ty = fixture_adt(&fixture.db, left);
    let args = GenericArgs::new_from_slice(&[GenericArg::from(ty.as_ref())]).store();
    let env = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: ParamEnv::empty(),
        krate: right,
    }
    .store();
    assert!(
        fixture
            .db
            .const_eval(constant, args.as_ref(), Some(env.as_ref(&fixture.db)))
            .is_ok()
    );
    assert!(
        fixture
            .db
            .const_eval(constant, GenericArgs::empty(), None)
            .is_ok()
    );
    // The span map of each ordinary file read is classified too: `real_span_map` has an ownership
    // policy, so its memo counts as shared, and as owned or unclassified for a context's copy.
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (stats.memberships, stats.shared, stats.unclassified),
        (4, 6, 0)
    );
    let retired = salsa::retire_owned_values(&mut fixture.db, &[left.as_id()]);
    assert_eq!(
        (retired.visited, retired.protected, retired.released),
        (2, 1, 1)
    );
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[right.as_id()]).released,
        2
    );
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    let value = fixture
        .db
        .const_eval(constant, args.as_ref(), Some(env.as_ref(&fixture.db)))
        .unwrap();
    assert_eq!(value.memory.as_ref(), &[7]);
}

#[test]
fn anonymous_const_evaluation_uses_its_signature_owner_and_reenters() {
    use ra_ap_hir_ty::db::{AnonConstId, HirDatabase};
    use ra_ap_hir_ty::next_solver::GenericArgs;
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build(
        "pub fn with_array(value: [u8; { let length = 3; length }]) {}",
        1,
    );
    let root = fixture.contexts[0];
    enable_fixture_target(&mut fixture.db, root);
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let function = declared_functions(&fixture.db, root)[0];
    let anon = AnonConstId::all_from_signature(&fixture.db, function.into())
        .next()
        .unwrap()
        .as_id();
    use salsa::plumbing::FromId;
    let first = fixture
        .db
        .anon_const_eval(AnonConstId::from_id(anon), GenericArgs::empty(), None)
        .unwrap()
        .memory
        .to_vec();
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!((stats.memberships, stats.unclassified), (3, 0));
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        3
    );
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    assert_eq!(
        fixture
            .db
            .anon_const_eval(AnonConstId::from_id(anon), GenericArgs::empty(), None)
            .unwrap()
            .memory
            .as_ref(),
        first
    );
}

#[test]
fn closure_mir_owned_by_local_instantiation_preserves_shared_instantiation() {
    use ra_ap_hir_ty::db::{HirDatabase, InternedClosureId};
    use ra_ap_hir_ty::display::DisplayTarget;
    use ra_ap_hir_ty::next_solver::{GenericArg, GenericArgs, ParamEnv};
    use salsa::plumbing::FromId;
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build_with_dependency(
        "pub struct Local;",
        1,
        "pub struct Shared; pub fn make<T>() { let value = || {}; }",
    );
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let root = fixture.contexts[0];
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let function = declared_functions(&fixture.db, shared)[0];
    let closure = fixture.db.mir_body(function.into()).unwrap().closures[0].as_id();
    let local = fixture_adt(&fixture.db, root);
    let shared_type = fixture_adt(&fixture.db, shared);
    let local_args = GenericArgs::new_from_slice(&[GenericArg::from(local.as_ref())]).store();
    let shared_args =
        GenericArgs::new_from_slice(&[GenericArg::from(shared_type.as_ref())]).store();
    let env = ra_ap_hir_ty::ParamEnvAndCrate {
        param_env: ParamEnv::empty(),
        krate: shared,
    }
    .store();
    let render = |db: &RootDatabase, args| {
        db.monomorphized_mir_body_for_closure(
            InternedClosureId::from_id(closure),
            args,
            env.clone(),
        )
        .unwrap()
        .pretty_print(db, DisplayTarget::from_crate(db, shared))
    };
    let expected = render(&fixture.db, local_args.clone());
    let shared_mir = render(&fixture.db, shared_args.clone());
    // The span map of each ordinary file read is classified too: `real_span_map` has an ownership
    // policy, so its memo counts as shared, and as owned or unclassified for a context's copy.
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (stats.memberships, stats.shared, stats.unclassified),
        (1, 3, 0)
    );
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        1
    );
    assert_eq!(render(&fixture.db, shared_args), shared_mir);
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    assert_eq!(render(&fixture.db, local_args), expected);
}

fn held_family(db: &mut RootDatabase, family: &str) -> u64 {
    let mut held = 0;
    db.values_in_memory(false, true, &[family], &mut |_, count| held += count);
    held
}

#[test]
fn associated_shorthand_retires_local_resolution_and_preserves_shared_resolution() {
    use ra_ap_hir_ty::db::HirDatabase;
    let _fixture = FIXTURE.lock().unwrap();
    let text = "pub trait Source { type Output; } pub fn project<T: Source>(value: T::Output) {}";
    let mut fixture = Fixture::build_with_dependency(text, 1, text);
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let root = fixture.contexts[0];
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let local = declared_functions(&fixture.db, root)[0];
    let shared_fn = declared_functions(&fixture.db, shared)[0];
    let expected = ra_ap_hir_ty::attach_db(&fixture.db, || {
        format!("{:?}", fixture.db.fn_sig_for_fn_with_diagnostics(local))
    });
    fixture.db.fn_sig_for_fn_with_diagnostics(shared_fn);
    let family = "resolve_type_param_assoc_type_shorthand";
    assert_eq!(held_family(&mut fixture.db, family), 4);
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).unclassified, 0);
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        2
    );
    assert_eq!(held_family(&mut fixture.db, family), 2);
    fixture.db.drop_regenerable_values();
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    assert_eq!(
        ra_ap_hir_ty::attach_db(&fixture.db, || format!(
            "{:?}",
            fixture.db.fn_sig_for_fn_with_diagnostics(local)
        )),
        expected
    );
    assert_eq!(held_family(&mut fixture.db, family), 2);
}

#[test]
fn specialization_protects_both_impl_owners_and_preserves_shared_pairs() {
    use ra_ap_hir_ty::next_solver::DbInterner;
    use rustc_type_ir::Interner;
    let _fixture = FIXTURE.lock().unwrap();
    let text = "#![feature(min_specialization)] pub trait Trait {} pub struct Local; impl Trait for Local {}";
    let mut fixture = Fixture::build_with_dependency(text, 2, text);
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let (left, right) = (fixture.contexts[0], fixture.contexts[1]);
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    let implementation = |db: &RootDatabase, krate| {
        crate_def_map(db, krate)
            .modules(db)
            .flat_map(|(_, m)| m.scope.impls())
            .next()
            .unwrap()
    };
    let left_impl = implementation(&fixture.db, left);
    let right_impl = implementation(&fixture.db, right);
    let shared_impl = implementation(&fixture.db, shared);
    let specializes = |db: &RootDatabase, a: ra_ap_hir_def::ImplId, b: ra_ap_hir_def::ImplId| {
        DbInterner::new_no_crate(db).impl_specializes(a.into(), b.into())
    };
    assert!(!specializes(&fixture.db, left_impl, right_impl));
    assert!(specializes(&fixture.db, left_impl, left_impl));
    assert!(specializes(&fixture.db, shared_impl, shared_impl));
    let family = "specializes_query";
    assert_eq!(held_family(&mut fixture.db, family), 3);
    let report = salsa::retire_owned_values(&mut fixture.db, &[left.as_id()]);
    assert_eq!((report.protected, report.released), (1, 1));
    assert_eq!(held_family(&mut fixture.db, family), 2);
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[right.as_id()]).released,
        1
    );
    assert_eq!(held_family(&mut fixture.db, family), 1);
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    assert!(!specializes(&fixture.db, left_impl, right_impl));
    assert_eq!(salsa::owner_index_stats(&mut fixture.db).unclassified, 0);
}

fn span_key(db: &RootDatabase, file: HirFileId) -> ra_ap_hir_expand::ProcMacroSpanKey<'_> {
    use ra_ap_syntax::{AstNode, ast};
    let function = file
        .parse_or_expand(db)
        .descendants()
        .find_map(ast::Fn::cast)
        .unwrap();
    let ast = ra_ap_hir_expand::InFile::new(file, file.ast_id_map(db).ast_id(&function));
    ra_ap_hir_expand::ProcMacroSpanKey::new(db, ast)
}

#[test]
fn proc_macro_spans_follow_definition_source_and_fail_closed_for_unassociated_copies() {
    use ra_ap_hir_expand::{EditionedFileId, proc_macro_span};
    use ra_ap_ide_db::base_db::{SourceRootId, TOOL_SOURCE_ROOTS, set_tool_root_crates};
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build("pub fn definition() {}", 2);
    let (left, right) = (fixture.contexts[0], fixture.contexts[1]);
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id(), right.as_id()]);
    for (offset, krate) in [left, right].into_iter().enumerate() {
        let file = FileId::from_raw(offset as u32 + 2);
        let root = SourceRootId(TOOL_SOURCE_ROOTS + offset as u32);
        let mut files = FileSet::default();
        files.insert(file, VfsPath::new_virtual_path(format!("/{offset}/lib.rs")));
        fixture.db.set_source_root_with_durability(
            root,
            triomphe::Arc::new(SourceRoot::new_local(files)),
            salsa::Durability::HIGH,
        );
        fixture
            .db
            .set_file_source_root_with_durability(file, root, salsa::Durability::HIGH);
        if offset == 0 {
            set_tool_root_crates(
                &mut fixture.db,
                root,
                Arc::from([krate]),
                salsa::Durability::HIGH,
            );
        }
    }
    let file = |db: &RootDatabase, id| {
        HirFileId::FileId(EditionedFileId::new(
            db,
            FileId::from_raw(id),
            Edition::CURRENT,
        ))
    };
    let local = span_key(&fixture.db, file(&fixture.db, 2)).as_id();
    let shared = span_key(&fixture.db, file(&fixture.db, 0)).as_id();
    let unknown = span_key(&fixture.db, file(&fixture.db, 3)).as_id();
    use ra_ap_hir_expand::ProcMacroSpanKey;
    use salsa::plumbing::FromId;
    let expected = proc_macro_span(&fixture.db, ProcMacroSpanKey::from_id(local));
    let shared_span = proc_macro_span(&fixture.db, ProcMacroSpanKey::from_id(shared));
    proc_macro_span(&fixture.db, ProcMacroSpanKey::from_id(unknown));
    // The three files' span maps are classified like their spans: one owned by the copy, one
    // shared, one unclassified, in addition to the three spans.
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (stats.memberships, stats.shared, stats.unclassified),
        (2, 2, 2)
    );
    // The copy's span and the span map of its file are both released.
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[left.as_id()]).released,
        2
    );
    assert_eq!(held_family(&mut fixture.db, "proc_macro_span"), 2);
    assert_eq!(
        proc_macro_span(&fixture.db, ProcMacroSpanKey::from_id(shared)),
        shared_span
    );
    salsa::activate_owner_roots(&mut fixture.db, &[left.as_id()]);
    assert_eq!(
        proc_macro_span(&fixture.db, ProcMacroSpanKey::from_id(local)),
        expected
    );
    // The association itself is a tracked dependency: repair it without losing the AST identity.
    set_tool_root_crates(
        &mut fixture.db,
        SourceRootId(TOOL_SOURCE_ROOTS + 1),
        Arc::from([right]),
        salsa::Durability::HIGH,
    );
    proc_macro_span(&fixture.db, ProcMacroSpanKey::from_id(unknown));
    // The repair reclassifies the unknown file's span map with its span: both are now owned by
    // the repaired root, as the local file's span and span map are by the first.
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (stats.memberships, stats.shared, stats.unclassified),
        (4, 2, 0)
    );
}

#[test]
fn proc_macro_spans_in_expansions_follow_the_expansion_crate() {
    use ra_ap_hir_expand::proc_macro_span;
    let _fixture = FIXTURE.lock().unwrap();
    let text = "macro_rules! make { () => { pub fn generated() {} } } make!();";
    let mut fixture = Fixture::build_with_dependency(text, 1, text);
    let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
    let root = fixture.contexts[0];
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    let expansion = |db: &RootDatabase, krate| {
        let call = crate_def_map(db, krate)
            .modules(db)
            .flat_map(|(_, module)| module.scope.all_macro_calls())
            .next()
            .unwrap();
        HirFileId::MacroFile(call)
    };
    let local = expansion(&fixture.db, root);
    let shared = expansion(&fixture.db, shared);
    let expected = proc_macro_span(&fixture.db, span_key(&fixture.db, local));
    let shared_span = proc_macro_span(&fixture.db, span_key(&fixture.db, shared));
    assert_eq!(held_family(&mut fixture.db, "proc_macro_span"), 2);
    // The span map of each ordinary file read is classified too: `real_span_map` has an ownership
    // policy, so its memo counts as shared, and as owned or unclassified for a context's copy.
    let stats = salsa::owner_index_stats(&mut fixture.db);
    assert_eq!(
        (stats.memberships, stats.shared, stats.unclassified),
        (1, 3, 0)
    );
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &[root.as_id()]).released,
        1
    );
    assert_eq!(held_family(&mut fixture.db, "proc_macro_span"), 1);
    assert_eq!(
        proc_macro_span(&fixture.db, span_key(&fixture.db, shared)),
        shared_span
    );
    salsa::activate_owner_roots(&mut fixture.db, &[root.as_id()]);
    assert_eq!(
        proc_macro_span(&fixture.db, span_key(&fixture.db, local)),
        expected
    );
}

#[test]
fn combined_owner_families_scale_without_visiting_shared_or_historical_keys() {
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::{DbInterner, GenericArg, GenericArgs, ParamEnv, Ty, TyKind};
    let _fixture = FIXTURE.lock().unwrap();
    for live in [1, 4, 16] {
        for shared_count in [1, 8] {
            for history in [0, 4] {
                let mut fixture = Fixture::build_with_dependency(
                    "pub struct Local;",
                    live + history,
                    "pub struct Shared; pub fn identity<T>(value: T) -> T { value }",
                );
                let shared = fixture.graph.clone().set_in_db(&mut fixture.db)[&fixture.dependency];
                let function = declared_functions(&fixture.db, shared)[0];
                let shared_type = fixture_adt(&fixture.db, shared);
                let TyKind::Adt(adt, _) = shared_type.as_ref().kind() else {
                    panic!("ADT")
                };
                let adt = adt.def_id();
                let environment = ra_ap_hir_ty::ParamEnvAndCrate {
                    param_env: ParamEnv::empty(),
                    krate: shared,
                }
                .store();
                let shared_types: Vec<_> = (0..shared_count)
                    .map(|index| {
                        Ty::new(
                            DbInterner::new_no_crate(&fixture.db),
                            TyKind::Tuple(ra_ap_hir_ty::next_solver::Tys::new_from_slice(
                                &vec![shared_type.as_ref(); index],
                            )),
                        )
                        .store()
                    })
                    .collect();
                let shared_mir: Vec<_> = shared_types
                    .iter()
                    .map(|ty| {
                        instantiated_mir(&fixture.db, function, std::slice::from_ref(ty), shared)
                    })
                    .collect();
                let roots: Vec<_> = fixture.contexts.iter().map(AsId::as_id).collect();
                salsa::activate_owner_roots(&mut fixture.db, &roots);
                let local_types: Vec<_> = fixture
                    .contexts
                    .iter()
                    .map(|&root| fixture_adt(&fixture.db, root))
                    .collect();
                let warm = |db: &RootDatabase, ty: &ra_ap_hir_ty::next_solver::StoredTy| {
                    let mir = instantiated_mir(db, function, std::slice::from_ref(ty), shared);
                    assert!(db.layout_of_ty(ty.clone(), environment.clone()).is_err());
                    assert!(
                        db.layout_of_adt(
                            adt,
                            GenericArgs::new_from_slice(&[GenericArg::from(ty.as_ref())]).store(),
                            environment.clone()
                        )
                        .is_err()
                    );
                    mir
                };
                for (index, ty) in local_types[..history].iter().enumerate() {
                    warm(&fixture.db, ty);
                    let report =
                        salsa::retire_owned_values(&mut fixture.db, &roots[index..index + 1]);
                    assert_eq!((report.visited, report.released), (3, 3));
                }
                let expected: Vec<_> = local_types[history..]
                    .iter()
                    .map(|ty| warm(&fixture.db, ty))
                    .collect();
                for index in 0..live {
                    let report = salsa::retire_owned_values(
                        &mut fixture.db,
                        &roots[history + index..history + index + 1],
                    );
                    assert_eq!(
                        (report.visited, report.selected, report.released),
                        (3, 3, 3)
                    );
                    let stats = salsa::owner_index_stats(&mut fixture.db);
                    assert_eq!(
                        (
                            stats.memberships,
                            stats.buckets,
                            stats.shared,
                            stats.unclassified
                        ),
                        (
                            (live - index - 1) * 3,
                            live - index - 1,
                            // The span map of each context crate's file and of the dependency's
                            // is classified shared too: these fixture crates are ordinary.
                            shared_count + live + history + 1,
                            0
                        )
                    );
                    for next in index + 1..live {
                        assert_eq!(
                            warm(&fixture.db, &local_types[history + next]),
                            expected[next]
                        );
                    }
                    for (ty, expected) in shared_types.iter().zip(&shared_mir) {
                        assert_eq!(
                            instantiated_mir(
                                &fixture.db,
                                function,
                                std::slice::from_ref(ty),
                                shared
                            ),
                            *expected
                        );
                    }
                    assert_eq!(salsa::owner_index_stats(&mut fixture.db), stats);
                }
                assert_eq!(salsa::owner_index_stats(&mut fixture.db).capacity, 0);
                salsa::activate_owner_roots(&mut fixture.db, &roots[history..history + 1]);
                assert_eq!(warm(&fixture.db, &local_types[history]), expected[0]);
            }
        }
    }
}

#[cfg(feature = "hotpath-alloc")]
#[test]
fn published_hotpath_measures_classifier_traffic_and_skips_cache_hits()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "owner_classifier_capture_fixture"])
        .env("CORDIAL_OWNER_FIXTURE", directory.path())
        .env("HOTPATH_ALLOC_CUMULATIVE", "false")
        .env("HOTPATH_ALLOC_METRIC", "bytes")
        .env_remove("CORDIAL_PERF_PROFILE_DIR")
        .status()?;
    assert!(status.success());
    let captures = cordial::perf::read_captures(directory.path())?;
    let manifest = captures[0].manifest.as_ref().ok_or("missing manifest")?;
    assert_eq!(manifest.hotpath_version, "0.31.2");
    let report: serde_json::Value =
        serde_json::from_reader(std::fs::File::open(&manifest.report)?)?;
    let functions = report["functions_alloc"]["data"]
        .as_array()
        .ok_or("missing allocations")?;
    let row = functions
        .iter()
        .find(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| name.ends_with("type_layout_owners"))
        })
        .ok_or("missing classifier")?;
    assert_eq!(
        row["calls"], 32,
        "16 cold calls and 16 re-entries; 16 cache hits do not classify"
    );
    let traffic = cordial::perf::parse_bytes(row["total"].as_str().ok_or("missing bytes")?)
        .ok_or("invalid bytes")?;
    assert!(traffic > 0);
    println!("published Hotpath classifier fixture: {row}");
    Ok(())
}

#[cfg(feature = "hotpath-alloc")]
#[test]
fn owner_classifier_capture_fixture() -> Result<(), Box<dyn std::error::Error>> {
    use cordial::profiling::{Capture, FinishReason, Identity};
    use ra_ap_hir_ty::db::HirDatabase;
    use ra_ap_hir_ty::next_solver::ParamEnv;
    let Some(directory) = std::env::var_os("CORDIAL_OWNER_FIXTURE") else {
        return Ok(());
    };
    let mut fixture = Fixture::build("pub struct Local;", 16);
    let roots: Vec<_> = fixture.contexts.iter().map(AsId::as_id).collect();
    salsa::activate_owner_roots(&mut fixture.db, &roots);
    let arguments: Vec<_> = fixture
        .contexts
        .iter()
        .map(|&root| {
            (
                fixture_adt(&fixture.db, root),
                ra_ap_hir_ty::ParamEnvAndCrate {
                    param_env: ParamEnv::empty(),
                    krate: root,
                }
                .store(),
            )
        })
        .collect();
    let mut capture = Capture::start(std::path::Path::new(&directory), Identity::default())?;
    for _ in 0..2 {
        for (ty, env) in &arguments {
            assert!(fixture.db.layout_of_ty(ty.clone(), env.clone()).is_err());
        }
    }
    assert_eq!(
        salsa::retire_owned_values(&mut fixture.db, &roots).released,
        16
    );
    salsa::activate_owner_roots(&mut fixture.db, &roots);
    for (ty, env) in &arguments {
        assert!(fixture.db.layout_of_ty(ty.clone(), env.clone()).is_err());
    }
    capture.finish(FinishReason::Normal)?;
    Ok(())
}

/// What a restored run reads after the maps it saved, as a reversible condition: the same fixture with something the checks below must see and with nothing.
#[derive(Clone, Copy)]
enum Afterwards {
    /// A restored run asks for what `lang_items` asks.
    NothingToSee,
    /// A restored run also asks for the map's fingerprint, which reads the owner.
    SomethingToCatch,
}

/// The maps a crate holds decoded, by name: what a read warmed and no more.
fn held_map_names(db: &mut RootDatabase, krate: Crate) -> std::collections::BTreeSet<&'static str> {
    let mut held = std::collections::BTreeSet::new();
    db.values_in_memory_for_inputs(
        &[krate.as_id()],
        false,
        true,
        &["crate_local_def_map", "external_def_map", "local_def_map"],
        &mut |name, count| {
            if count > 0 {
                held.insert(name);
            }
        },
    );
    held
}

fn maps_a_restored_run_holds(afterwards: Afterwards) -> std::collections::BTreeSet<&'static str> {
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let mut fixture = Fixture::new();
    fixture.add_dependency();
    let dependency = ra_ap_ide_db::base_db::all_crates(&fixture.db)
        .iter()
        .copied()
        .find(|krate| *krate != fixture.krate)
        .unwrap();
    for krate in [dependency, fixture.krate] {
        external_items(&fixture.db, krate);
        ra_ap_hir_def::lang_item::lang_items(&fixture.db, krate);
    }
    fixture.restore();
    for krate in [fixture.krate, dependency] {
        external_items(&fixture.db, krate);
        ra_ap_hir_def::lang_item::lang_items(&fixture.db, krate);
    }
    if let Afterwards::SomethingToCatch = afterwards {
        def_map_fingerprint(&fixture.db, fixture.krate);
    }
    held_map_names(&mut fixture.db, fixture.krate)
}

#[test]
fn a_check_of_the_maps_a_restored_run_decodes_sees_the_owner_decoded_and_is_quiet_when_it_is_not() {
    let _fixture = FIXTURE.lock().unwrap();
    let only_the_projection: std::collections::BTreeSet<&str> = ["external_def_map"].into();
    assert_eq!(
        maps_a_restored_run_holds(Afterwards::NothingToSee),
        only_the_projection
    );
    assert_ne!(
        maps_a_restored_run_holds(Afterwards::SomethingToCatch),
        only_the_projection,
        "a restored run that reads the owner holds it decoded, and the check says so"
    );
}

/// What is regenerable after one round of dropping and spilling: nothing, unless a query that is not saved has been read.
#[derive(Clone, Copy)]
enum Read {
    NothingToSee,
    SomethingToCatch,
}

/// Not persisted: what a drop of the regenerable values drops.
#[salsa::tracked(returns(copy))]
fn unsaved_module_marker(db: &dyn SourceDatabase, module: ra_ap_hir_def::ModuleIdLt<'_>) -> bool {
    module.containing_module_inside_def_map(db).is_some()
}

fn dropped_in_the_second_round(read: Read) -> u64 {
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let mut fixture = Fixture::new();
    let modules = fixture.modules();
    ra_ap_hir_def::lang_item::lang_items(&fixture.db, fixture.krate);
    fixture.db.drop_regenerable_values();
    fixture.db.spill_persisted();
    assert_eq!(fixture.modules(), modules);
    if let Read::SomethingToCatch = read {
        unsaved_module_marker(&fixture.db, modules[0]);
    }
    fixture.db.drop_regenerable_values()
}

#[test]
fn what_is_regenerable_after_a_round_is_seen_when_a_query_that_is_not_saved_was_read_and_none_when_it_was_not() {
    let _fixture = FIXTURE.lock().unwrap();
    assert_eq!(dropped_in_the_second_round(Read::NothingToSee), 0);
    assert!(dropped_in_the_second_round(Read::SomethingToCatch) > 0);
}

/// The saved state's modules against a restored map's, as a reversible condition: with a module the save did not have, or without.
#[derive(Clone, Copy)]
enum Between {
    NothingToSee,
    SomethingToCatch,
}

fn modules_saved_and_restored(between: Between) -> (Vec<ra_ap_hir_def::ModuleId>, Vec<ra_ap_hir_def::ModuleId>) {
    let _reset = ResetStore;
    salsa::set_spill_store(Some(Arc::new(Store::default())));
    let mut fixture = Fixture::new();
    let saved = fixture.modules();
    fixture.restore();
    if let Between::SomethingToCatch = between {
        fixture.edit("pub mod nested { pub fn original() {} } pub mod extra {}");
    }
    (saved, fixture.modules())
}

#[test]
fn the_modules_a_restored_map_has_are_compared_with_the_saved_ones_and_a_new_module_is_seen() {
    let _fixture = FIXTURE.lock().unwrap();
    let (saved, restored) = modules_saved_and_restored(Between::NothingToSee);
    assert_eq!(saved, restored, "the restored map has the modules the saved one had");
    let (saved, restored) = modules_saved_and_restored(Between::SomethingToCatch);
    assert_ne!(saved, restored, "a module the save did not have is seen");
}

/// How many item trees are lowered when the map of a crate of `files` files is made again after an edit to one file, in a process that took up the state.
fn trees_lowered_after_an_edit(files: usize, seeded: bool) -> u64 {
    cordial::init_tracing();
    let mut fixture = Fixture::many_files(files);
    assert_eq!(crate_def_map(&fixture.db, fixture.krate).modules(&fixture.db).count(), files + 1, "not vacuous: a module for each file");
    if seeded {
        fixture.restore_as_a_session_does();
    } else {
        fixture.restore();
    }
    fixture.edit_file(1, "pub fn edited() {}\n");
    let before = cordial::LiveStatus::global().run_counts();
    let _ = crate_def_map(&fixture.db, fixture.krate);
    let ran = cordial::LiveStatus::global().ran_since(&before, usize::MAX);
    tracing::info!(target: "cordial::specimen", files, seeded, ran = ?ran, "what ran to make the map again after the edit");
    ran.into_iter().find(|(name, _)| name == "file_item_tree_query").map_or(0, |(_, count)| count)
}

/// A crate's map made again after an edit, in a process that took up a saved state, lowers the item trees of the files that changed and of no others: the number does not grow with
/// the files the edit did not touch. A process that took the state up and did not read what the map was made from (the record) lowers every file's.
#[test]
fn an_edit_to_one_file_after_a_restore_lowers_the_tree_of_that_file_and_of_no_other() {
    let _fixture = FIXTURE.lock().unwrap();
    let (small, large) = (trees_lowered_after_an_edit(4, true), trees_lowered_after_an_edit(16, true));
    assert!(small >= 1, "not vacuous: the edited file's tree is lowered: {small}");
    assert_eq!(large, small, "the trees lowered grow with the files the edit did not touch: {small} over 4 files, {large} over 16");
}

#[test]
fn an_edit_to_one_file_after_a_restore_that_took_up_nothing_of_the_map_lowers_every_tree() {
    let _fixture = FIXTURE.lock().unwrap();
    let (small, large) = (trees_lowered_after_an_edit(4, false), trees_lowered_after_an_edit(16, false));
    assert!(large > small, "every file's tree is lowered when nothing of the map before is known: {small} over 4 files, {large} over 16");
}

/// What the flipped state makes that the ordinary one does not have: a macro call that only the flag declares, `calls` of them, each making a type and an impl.
fn gated_macro_calls(calls: usize, in_a_module: bool) -> String {
    let mut text = String::from("macro_rules! make { ($n:ident) => { pub struct $n; impl $n { pub fn get(&self) -> u32 { 1 } } }; }\n");
    if in_a_module {
        text.push_str("#[cfg(flag)]\npub mod only_flagged {\n");
        for call in 0..calls {
            text.push_str(&format!("    make!(S{call});\n"));
        }
        text.push_str("}\n");
    } else {
        for call in 0..calls {
            text.push_str(&format!("#[cfg(flag)]\nmake!(S{call});\n"));
        }
    }
    text
}

/// What an analysis reads of what the macro calls made: the items of each impl and the flags and signature of its methods.
fn read_what_the_calls_made(db: &RootDatabase, krate: Crate) {
    let impls: Vec<_> = crate_def_map(db, krate).modules(db).flat_map(|(_, module)| module.scope.impls().collect::<Vec<_>>()).collect();
    for implementation in impls {
        let (items, _) = ra_ap_hir_def::nameres::assoc::ImplItems::of(db, implementation);
        for (_, item) in items.items.iter() {
            if let ra_ap_hir_def::AssocItemId::FunctionId(function) = *item {
                let _ = ra_ap_hir_def::attrs::AttrFlags::query(db, function.into());
                let _ = ra_ap_hir_def::signatures::FunctionSignature::of(db, function);
            }
        }
    }
}

/// What the first and the second flip in of a state that was saved after the first execute, when what only the flip makes is `Kept` in the saved state or `Forgotten` as it is.
#[derive(Clone, Copy, Debug)]
enum FlippedOnly {
    Forgotten,
    Kept,
}

fn executed_flipping_in_twice(calls: usize, in_a_module: bool, flipped_only: FlippedOnly) -> (u64, u64) {
    use salsa::Setter as _;
    cordial::init_tracing();
    let mut fixture = Fixture::build(&gated_macro_calls(calls, in_a_module), 0);
    let krate = fixture.krate;
    let ordinary_cfg = krate.cfg_options(&fixture.db).clone();
    let mut flipped = ordinary_cfg.clone();
    flipped.insert_atom(Symbol::intern("flag"));
    read_what_the_calls_made(&fixture.db, krate);
    tracing::info!(target: "cordial::specimen", "step: the ordinary read is done");
    let ordinary_keys: std::collections::HashSet<salsa::Id> = crate_declared_query_keys(&mut fixture.db, krate).into_iter().collect();
    let start = salsa::plumbing::current_revision(&fixture.db);

    let before = cordial::LiveStatus::global().run_counts();
    krate.set_cfg_options(&mut fixture.db).to(flipped.clone());
    read_what_the_calls_made(&fixture.db, krate);
    tracing::info!(target: "cordial::specimen", "step: the flipped read is done");
    let first: u64 = cordial::LiveStatus::global().ran_since(&before, usize::MAX).iter().map(|(_, count)| count).sum();
    assert!(crate_def_map(&fixture.db, krate).modules(&fixture.db).count() >= 1, "not vacuous");

    let only: Vec<salsa::Id> = crate_declared_query_keys(&mut fixture.db, krate).into_iter().filter(|key| !ordinary_keys.contains(key)).collect();
    assert!(!only.is_empty(), "not vacuous: the flip declares what the ordinary build does not");
    tracing::info!(target: "cordial::specimen", "step: the keys only the flip declares are known");
    krate.set_cfg_options(&mut fixture.db).to(ordinary_cfg);
    let _ = <dyn Database>::forget_memos_changed_after(&mut fixture.db, start);
    if let FlippedOnly::Forgotten = flipped_only {
        let _ = <dyn Database>::forget_memos_for_inputs(&mut fixture.db, &only);
    }
    // The ordinary state is settled before anything is saved: the maps are made again in it, as a pass does when its flips are done.
    read_what_the_calls_made(&fixture.db, krate);
    tracing::info!(target: "cordial::specimen", "step: settled, saving");
    fixture.restore_as_a_session_does();
    tracing::info!(target: "cordial::specimen", "step: restored");

    let before = cordial::LiveStatus::global().run_counts();
    krate.set_cfg_options(&mut fixture.db).to(flipped);
    read_what_the_calls_made(&fixture.db, krate);
    let second: u64 = cordial::LiveStatus::global().ran_since(&before, usize::MAX).iter().map(|(_, count)| count).sum();
    tracing::info!(target: "cordial::specimen", calls, in_a_module, ?flipped_only, first, second, ran = ?cordial::LiveStatus::global().ran_since(&before, usize::MAX), "what the flip in executed, the first time and after a save and a restore");
    (first, second)
}

#[test]
fn what_only_the_flip_makes_is_executed_again_when_it_is_flipped_in_after_a_restore_unless_it_was_kept() {
    let _fixture = FIXTURE.lock().unwrap();
    let (first, forgotten) = executed_flipping_in_twice(8, false, FlippedOnly::Forgotten);
    let (_, kept) = executed_flipping_in_twice(8, false, FlippedOnly::Kept);
    assert!(forgotten >= first / 2, "not vacuous: what is forgotten is done again: {first} the first time, {forgotten} after");
    assert!(kept < forgotten, "keeping what only the flip makes: {kept} executed, against {forgotten} when it is forgotten");
}

/// The same, with what only the flip makes inside a module that only the flip declares.
#[test]
fn what_only_the_flip_makes_in_a_module_only_the_flip_declares_is_kept_or_forgotten_without_a_panic() {
    let _fixture = FIXTURE.lock().unwrap();
    let (first, forgotten) = executed_flipping_in_twice(8, true, FlippedOnly::Forgotten);
    let (_, kept) = executed_flipping_in_twice(8, true, FlippedOnly::Kept);
    assert!(forgotten >= first / 2, "not vacuous: {first} the first time, {forgotten} after");
    assert!(kept <= forgotten, "{kept} executed when kept, against {forgotten} when forgotten");
}

/// Whether the flipped map that an earlier process made is installed before the flip in of a process that took up the state.
#[derive(Clone, Copy, Debug)]
enum FlippedMapInstalled {
    Not,
    Installed,
}

/// What the flip in executes, by query, in a process that took up the state a flip was made in, with the flip's map installed or not.
fn executed_flipping_in_after_a_restore(calls: usize, installed: FlippedMapInstalled) -> std::collections::BTreeMap<String, u64> {
    use salsa::Setter as _;
    cordial::init_tracing();
    // The macro is the dependency's, exported and called by its path: a module that defines a macro, and the modules that inherit its textual scope, are made again whatever
    // the map before says.
    // The calls are in a module of the crate: the items of the root are collected whatever the map before says, and a module is taken as it was.
    let main: String = format!("pub mod made {{\n{}}}\n", (0..calls).map(|call| format!("    #[cfg(flag)]\n    unused::make!(Made{call});\n")).collect::<String>());
    let dependency = "#[macro_export]\nmacro_rules! make { ($n:ident) => { pub struct $n; impl $n { pub fn get(&self) -> u32 { 1 } } }; }\n";
    let mut fixture = Fixture::build_with_dependency(&main, 0, dependency);
    fixture.add_dependency();
    let krate = fixture.krate;
    let ordinary_cfg = krate.cfg_options(&fixture.db).clone();
    let mut flipped = ordinary_cfg.clone();
    flipped.insert_atom(Symbol::intern("flag"));
    let _ = crate_def_map(&fixture.db, krate);
    let ordinary = ra_ap_hir_def::nameres::ordinary_modules(&fixture.db, krate);
    <dyn Database>::record_memo_layer(&mut fixture.db);
    krate.set_cfg_options(&mut fixture.db).to(flipped.clone());
    let _ = crate_def_map(&fixture.db, krate);
    // The flip's map, as the next process is told it: through the bytes a state keeps.
    let made = ra_ap_hir_def::nameres::capture_flipped_map(&fixture.db, krate, &ordinary).expect("the flip made a map");
    let told = rmp_serde::to_vec(&made).unwrap();
    krate.set_cfg_options(&mut fixture.db).to(ordinary_cfg);
    let _layer = <dyn Database>::end_memo_layer(&mut fixture.db);
    let _ = crate_def_map(&fixture.db, krate);
    fixture.restore_as_a_session_does();

    if let FlippedMapInstalled::Installed = installed {
        let map: ra_ap_hir_def::nameres::FlippedMap = rmp_serde::from_slice(&told).unwrap();
        let ordinary = ra_ap_hir_def::nameres::ordinary_modules(&fixture.db, krate);
        assert!(ra_ap_hir_def::nameres::install_flipped_map(&fixture.db, &map, &ordinary), "the flipped map can be installed over the ordinary one");
    }
    let before = cordial::LiveStatus::global().run_counts();
    krate.set_cfg_options(&mut fixture.db).to(flipped);
    // The map the flip makes, and the impls it declares: what makes a map is read, and not what is made of what it declares.
    let impls: usize = crate_def_map(&fixture.db, krate).modules(&fixture.db).map(|(_, module)| module.scope.impls().count()).sum();
    assert_eq!(impls, calls, "the flipped map declares the impl each call makes");
    cordial::LiveStatus::global().ran_since(&before, usize::MAX).into_iter().collect()
}

/// A process that took up the state, and is told the map a flip made in the process before it, makes the flip without making again what the flip's macro calls expand to. The
/// item tree of each expansion is saved with the state, so that is so whether or not the map was told: without it the map is collected again, from trees that are not made again.
#[test]
fn a_flip_in_after_a_restore_does_not_expand_again_what_the_flip_made_when_its_map_is_installed() {
    let _fixture = FIXTURE.lock().unwrap();
    let without = executed_flipping_in_after_a_restore(12, FlippedMapInstalled::Not);
    let with = executed_flipping_in_after_a_restore(12, FlippedMapInstalled::Installed);
    let of = |ran: &std::collections::BTreeMap<String, u64>, query: &str| ran.get(query).copied().unwrap_or(0);
    // What a macro call makes is parsed, given ast ids and lowered to an item tree once for each call; the file that holds the calls is one file.
    for (query, allowed) in [("MacroCallId::parse_macro_expansion_", 0), ("HirFileId::ast_id_map_", 1), ("file_item_tree_query", 1), ("macro_item_tree_query", 0)] {
        assert!(of(&without, query) <= allowed, "without the map the flip in makes {query} again for the calls: {without:?}");
        assert!(of(&with, query) <= allowed, "with the map installed the flip in makes {query} again for the calls: {with:?}");
    }
}

/// A state keeps the flags of every function it was made with, and the save verifies them: the flags of a function that an edit has taken away are none, and are not looked
/// for by an id the file no longer has.
#[test]
fn the_flags_of_a_function_an_edit_has_taken_away_are_none_and_are_not_looked_for_by_its_old_id() {
    let _fixture = FIXTURE.lock().unwrap();
    let mut fixture = Fixture::build("pub fn stays() {}\n#[inline]\npub fn gone() {}\n", 0);
    let krate = fixture.krate;
    let functions: Vec<_> = crate_def_map(&fixture.db, krate)
        .modules(&fixture.db)
        .flat_map(|(_, module)| module.scope.declarations().collect::<Vec<_>>())
        .filter_map(|def| match def {
            ra_ap_hir_def::ModuleDefId::FunctionId(function) => Some(function),
            _ => None,
        })
        .collect();
    assert_eq!(functions.len(), 2, "not vacuous: the crate has the two functions");
    for function in &functions {
        let _ = ra_ap_hir_def::attrs::AttrFlags::query(&fixture.db, (*function).into());
    }
    fixture.edit("pub fn stays() {}\n");
    // What the save's verification does: ask again for the flags of each function the state holds.
    for function in &functions {
        let _ = ra_ap_hir_def::attrs::AttrFlags::query(&fixture.db, (*function).into());
    }
}

/// A chain of `depth` macros, each expanding to a call of the one before, whose innermost makes a function: the text of a crate that has it.
fn nested_macros(depth: usize) -> String {
    let mut text = String::from("macro_rules! m0 { () => { pub fn made() {} }; }\n");
    for level in 1..=depth {
        text.push_str(&format!("macro_rules! m{level} {{ () => {{ m{}!(); }}; }}\n", level - 1));
    }
    text.push_str(&format!("m{depth}!();\n"));
    text
}

/// What a map says of a chain of nested macro expansions is said once for each call and not once for each way to reach it: a call is reached from the file of what it made, from the
/// hygiene context of each and from the calls made in it, so that a chain took twice as long for each level (a crate of amenable's size never finished its first save).
#[test]
fn the_fingerprint_of_a_chain_of_nested_expansions_takes_the_time_of_the_chain_and_not_of_its_ways() {
    let _fixture = FIXTURE.lock().unwrap();
    let chain = Fixture::build(&nested_macros(17), 0);
    let started = std::time::Instant::now();
    let said = def_map_fingerprint(&chain.db, chain.krate);
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_millis(400), "a chain of 17 expansions took {took:?}: the time doubles for each level");
    assert_eq!(said.volatile, 0, "what the chain says is the same in every process");
    // Saying each call once says what it is: a chain that differs in its innermost macro says something else.
    let other = Fixture::build(&nested_macros(17).replace("pub fn made() {}", "pub fn other() {}"), 0);
    assert_ne!(said.hash, def_map_fingerprint(&other.db, other.krate).hash, "not vacuous: what the innermost macro makes is in what the map says");
    // And the same chain says the same.
    let again = Fixture::build(&nested_macros(17), 0);
    assert_eq!(said.hash, def_map_fingerprint(&again.db, again.krate).hash);
}
