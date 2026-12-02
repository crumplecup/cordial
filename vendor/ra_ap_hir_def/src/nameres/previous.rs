//! The map a crate made the last time, kept for the next time.
//!
//! A crate's definition map is made again whenever something it read changed, and most of it is what it was: the
//! same modules, from the same files. What the last map was made from is kept beside the database (not in a query,
//! for it is a hint and not a result: a map made without it is the same map), and the next one takes from it the
//! modules that nothing it was made of has changed, with the ids they had (see `shared`).

use base_db::{Crate, FileId, SourceDatabase};
use rustc_hash::FxHashMap;
use std::sync::Mutex;
use triomphe::Arc;

use crate::{ModuleId, item_tree::file_item_tree, nameres::{DefMap, ModuleData}};

/// What a thing held when a map read it, in the way that the map can say whether it holds it still. A map made in this process says it by the address of the value, which is the
/// same value when the query that made it did not run again; a map made in another process, and saved, says it by a hash of what the value held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stamp {
    Address(usize),
    Hash(u64),
}

/// The modules of other crates a map was made reading, by the module that read them, while it is made.
pub(crate) struct Externals {
    /// The module being resolved for, when the module of another crate is read.
    pub(crate) by_module: FxHashMap<ModuleId, rustc_hash::FxHashSet<ModuleId>>,
    /// What was read on behalf of no module in particular.
    pub(crate) unattributed: rustc_hash::FxHashSet<ModuleId>,
    /// The modules of the crate itself that were read while the map of the crate was made, by the module they were read
    /// for: a module that imports a name through another module of its crate has read that module, whatever the name
    /// is defined in.
    pub(crate) local: FxHashMap<ModuleId, rustc_hash::FxHashSet<ModuleId>>,
}

struct Sink {
    krate: Crate,
    current: Option<ModuleId>,
    found: Externals,
}

thread_local! {
    static SINK: std::cell::RefCell<Option<Sink>> = const { std::cell::RefCell::new(None) };
    /// How many readers are looking at what was read before, which is not a read of the map being made.
    static LOOKING_BACK: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// While alive, what is read is not noted: it is the map made before being checked, not the map being made.
struct LookingBack;

impl LookingBack {
    fn new() -> Self {
        LOOKING_BACK.with(|count| count.set(count.get() + 1));
        Self
    }
}

impl Drop for LookingBack {
    fn drop(&mut self) {
        LOOKING_BACK.with(|count| count.set(count.get() - 1));
    }
}

/// While a crate's map is made, notes the modules of other crates that are read, and for which module.
pub(crate) struct Collecting {
    saved: Option<Sink>,
    ended: bool,
}

impl Collecting {
    pub(crate) fn begin(krate: Crate) -> Self {
        let mine = Sink {
            krate,
            current: None,
            found: Externals { by_module: FxHashMap::default(), unattributed: Default::default(), local: FxHashMap::default() },
        };
        let saved = SINK.with(|sink| sink.borrow_mut().replace(mine));
        Self { saved, ended: false }
    }

    /// What was read, and the notes of whatever was being made before this are as they were.
    pub(crate) fn end(mut self) -> Externals {
        self.ended = true;
        let mine = SINK.with(|sink| std::mem::replace(&mut *sink.borrow_mut(), self.saved.take()));
        mine.map(|sink| sink.found).unwrap_or(Externals {
            by_module: FxHashMap::default(),
            unattributed: Default::default(),
            local: FxHashMap::default(),
        })
    }
}

impl Drop for Collecting {
    fn drop(&mut self) {
        if !self.ended {
            SINK.with(|sink| *sink.borrow_mut() = self.saved.take());
        }
    }
}

/// While alive, what is read of another crate is read on behalf of `module`.
pub(crate) struct Reading {
    before: Option<ModuleId>,
}

impl Reading {
    pub(crate) fn for_module(module: ModuleId) -> Self {
        let before = SINK.with(|sink| {
            sink.borrow_mut().as_mut().and_then(|sink| sink.current.replace(module))
        });
        Self { before }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        SINK.with(|sink| {
            if let Some(sink) = sink.borrow_mut().as_mut() {
                sink.current = self.before;
            }
        });
    }
}

/// `module`, of the map of `owner`, is read. Noted when a map of another crate is being made.
pub(crate) fn note_read(owner: Crate, module: ModuleId) {
    if LOOKING_BACK.with(|count| count.get()) > 0 {
        return;
    }
    SINK.with(|sink| {
        if let Some(sink) = sink.borrow_mut().as_mut()
            && sink.krate != owner
        {
            match sink.current {
                Some(reader) => {
                    sink.found.by_module.entry(reader).or_default().insert(module);
                }
                None => {
                    sink.found.unattributed.insert(module);
                }
            }
        }
    });
}

/// `module`, of the map `owner` is making, is read: for the module whose imports are being resolved, if there is one. A
/// module that reads another module of its own crate depends on it as it depends on a glob's source, and the names it
/// imports through it are the ones that module has, not the ones the definitions say they are defined in.
pub(crate) fn note_local_read(owner: Crate, module: ModuleId) {
    if LOOKING_BACK.with(|count| count.get()) > 0 {
        return;
    }
    SINK.with(|sink| {
        if let Some(sink) = sink.borrow_mut().as_mut()
            && sink.krate == owner
            && let Some(reader) = sink.current
            && reader != module
        {
            sink.found.local.entry(reader).or_default().insert(module);
        }
    });
}

/// What a finished map cannot show of what it was made of: what a module might have read and did not find, and the
/// modules a glob import takes names from, which may have had none.
#[derive(Default)]
pub(crate) struct Reads {
    /// The modules that have something unresolved (an import, a macro call, a module file, an extern crate): a name
    /// that appears anywhere in the crate may resolve it.
    pub(crate) unresolved: rustc_hash::FxHashSet<ModuleId>,
    /// Each glob import: the module that imports, and the module it imports from.
    pub(crate) globs: Vec<(ModuleId, ModuleId)>,
    /// Each module of the crate that a module read while its names were resolved: the module that read, and the module it
    /// read. What an import through a module has is what that module has.
    pub(crate) locals: Vec<(ModuleId, ModuleId)>,
    /// The modules that read a module of another crate that has changed since. Not known when the map is made: it
    /// is said of the map made before, when the next is made.
    pub(crate) external_changed: rustc_hash::FxHashSet<ModuleId>,
    /// What the modules taken from the map made before had read of other crates: it is what that map recorded.
    pub(crate) carried_externals: FxHashMap<ModuleId, Vec<(ModuleId, Stamp)>>,
    /// What the trees of the files of the modules taken from the map made before held: the files did not change, and their trees are not lowered to say what they hold.
    pub(crate) carried_trees: FxHashMap<FileId, Stamp>,
}

/// What a crate's map was made from.
pub(crate) struct Built {
    pub(crate) reads: Reads,
    /// The modules of other crates each module read, with the address of what each held when it was read.
    pub(crate) externals: FxHashMap<ModuleId, Vec<(ModuleId, Stamp)>>,
    /// The modules of other crates read for no module in particular, with what each held.
    pub(crate) unattributed: Vec<(ModuleId, Stamp)>,
    /// What each module of another crate that was read held when the map was made, as a hash a record of the map says: taken then, in the state the map was made in, and not
    /// when the record is made, which may be in another (a flip's, or the ordinary one's after it).
    pub(crate) read_hashes: FxHashMap<ModuleId, u64>,
    /// The path of each module from the root, as `crate::a::b`, and its own name. Plain data, read when the map
    /// was made: a module this map has that the next does not is deleted in the revision that makes the next, and a
    /// struct that was read in a revision cannot be deleted in it.
    pub(crate) paths: FxHashMap<ModuleId, (String, hir_expand::name::Name)>,
    /// What the map said of each module that has something to say (the diagnostics).
    pub(crate) diagnostics: FxHashMap<ModuleId, Vec<super::diagnostics::DefDiagnostic>>,
    /// The root of the map.
    pub(crate) root: ModuleId,
    /// What each module of the map held, as the cells hold it.
    pub(crate) modules: FxHashMap<ModuleId, Arc<ModuleData>>,
    /// The address of the item tree each file of the map was made from. A tree that is made again with the same
    /// value keeps its address, as a query that does not change keeps its value; a tree that was dropped and made
    /// again, or that changed, does not.
    pub(crate) trees: FxHashMap<FileId, Stamp>,
    /// What each file whose module defines a macro said of macros (see [`macro_stamp`]).
    pub(crate) macros: FxHashMap<FileId, u64>,
}

/// What the cells and the record of a restored state hold of one crate's map, taken once before any map is made in the process (see [`seed_from_cells`]).
struct Seed {
    /// The modules, as the cells hold them.
    modules: FxHashMap<ModuleId, crate::nameres::LazyModuleData>,
    /// What the map was made from, which the state saved beside it: not for a crate that is not the workspace's, whose map nothing changes.
    record: Option<Arc<Record>>,
    /// What the map before it was, made of the two once a map is made of the crate, and kept until it is.
    built: Option<std::sync::Arc<Built>>,
}

type Seeds = Option<FxHashMap<Crate, Seed>>;

/// The maps each crate of a database made last.
#[derive(Default)]
pub(crate) struct Previous(Mutex<FxHashMap<Crate, std::sync::Arc<Built>>>, Mutex<Seeds>, Mutex<FxHashMap<Crate, std::sync::Arc<Built>>>, Mutex<Flips>);

/// What a pass of flips knows: the ordinary modules of each crate before it, and the flipped maps of each context (made in this process or taken from the state).
#[derive(Default)]
pub(crate) struct Flips {
    ordinary: FxHashMap<Crate, OrdinaryModules>,
    /// The map each crate had made last when the pass began, which is the ordinary build's (see [`end_flip_pass`]).
    before: FxHashMap<Crate, std::sync::Arc<Built>>,
    maps: std::collections::BTreeMap<String, Vec<FlippedMap>>,
}

/// What a map was made from, saved with it so that a process that takes up the state has what the process that made it had: which files' trees it was made from, what its modules
/// read and did not find, which modules of other crates they read, and what it said of each module. A stamp here is a hash, since an address means nothing to another process.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Record {
    pub(crate) root: ModuleId,
    /// The files whose item trees the map was made from, and what each held.
    pub(crate) files: Vec<(crate::HirFileId, u64)>,
    pub(crate) unresolved: Vec<ModuleId>,
    pub(crate) globs: Vec<(ModuleId, ModuleId)>,
    pub(crate) locals: Vec<(ModuleId, ModuleId)>,
    /// The modules of other crates each module read, and what each held.
    pub(crate) externals: Vec<(ModuleId, Vec<(ModuleId, u64)>)>,
    pub(crate) unattributed: Vec<(ModuleId, u64)>,
    pub(crate) diagnostics: Vec<(ModuleId, Vec<super::diagnostics::DefDiagnostic>)>,
    /// What each file whose module defines a macro said of macros (see [`macro_stamp`]).
    #[serde(default)]
    pub(crate) macros: Vec<(crate::HirFileId, u64)>,
}

/// What `file`, as `krate` has it, says of macros: its definitions, the macro calls in item position (which may define some), and its module declarations in order (which
/// say what is in the textual scope of which), without comments or spacing; and the crate's cfgs, which say which of them are in force. A file that changed and says the same
/// of macros defines what it defined.
#[tracing::instrument(level = "trace", skip(db))]
pub(crate) fn macro_stamp(db: &dyn SourceDatabase, file: crate::EditionedFileId, krate: Crate) -> u64 {
    use std::hash::{Hash, Hasher};
    use syntax::SyntaxKind;
    let mut hasher = std::hash::DefaultHasher::new();
    let mut cfgs: Vec<String> = krate.cfg_options(db).into_iter().map(ToString::to_string).collect();
    cfgs.sort();
    cfgs.hash(&mut hasher);
    let tree = file.parse(db).syntax_node();
    for node in tree.descendants() {
        let in_item_position = node.parent().is_some_and(|parent| matches!(parent.kind(), SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::MACRO_ITEMS));
        if !in_item_position || !matches!(node.kind(), SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_DEF | SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR | SyntaxKind::MODULE) {
            continue;
        }
        // A module's own items are said on their own, and not as part of the module.
        for child in node.children_with_tokens().filter(|child| child.kind() != SyntaxKind::ITEM_LIST) {
            let tokens = match child {
                syntax::NodeOrToken::Node(node) => node.descendants_with_tokens().filter_map(syntax::NodeOrToken::into_token).collect(),
                syntax::NodeOrToken::Token(token) => vec![token],
            };
            for token in tokens.into_iter().filter(|token| !matches!(token.kind(), SyntaxKind::WHITESPACE | SyntaxKind::COMMENT)) {
                token.text().hash(&mut hasher);
            }
        }
        u16::MAX.hash(&mut hasher);
    }
    hasher.finish()
}

/// Take, once, the modules of every crate from the cells that exist, when a state has just been restored. A
/// process that was restored from a saved state has the cells of every crate's map and nothing that remembers the maps
/// they were made from, so that the first map of a crate made in it had nothing to say what changed against, and said that
/// every key of the crate had. The cells hold what the map before them said of each module, until the map that is made
/// now makes them again, so it is taken before: and that is the same as what is remembered of a map made in this process.
/// A tracked struct has to be made again in a revision before it is read in it, so this is for the revision the state was
/// restored in, before any input is written, and not for a query that is making a map. In a process that was not restored
/// there are no cells, and nothing is taken.
pub(crate) fn seed_from_cells(db: &dyn SourceDatabase) {
    use salsa::plumbing::FromId as _;
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    if kept.1.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_some() {
        return;
    }
    let mut taken: FxHashMap<Crate, FxHashMap<ModuleId, crate::nameres::LazyModuleData>> = FxHashMap::default();
    for id in salsa::plumbing::live_struct_ids(db, "ModuleCellLt") {
        let cell = crate::nameres::ModuleCell::from_id(id);
        // What the state says is not what the map being made reads: nothing here is a dependency of it.
        let ((module, data), _) = salsa::keyed::unrecorded(db, || (cell.module(db), cell.data(db).clone()));
        taken.entry(module.krate(db)).or_default().insert(unsafe { module.to_static() }, data);
    }
    let crates = taken.len() as u64;
    let modules = taken.values().map(|modules| modules.len() as u64).sum::<u64>();
    // What each crate of the workspace's map was made from: a crate of another place is not changed by an edit, and its map is not made again.
    let mut recorded = 0u64;
    let seeded: FxHashMap<Crate, Seed> = taken
        .into_iter()
        .map(|(krate, modules)| {
            let record = krate.origin(db).is_local().then(|| {
                recorded += 1;
                salsa::keyed::unrecorded(db, || Arc::clone(crate::nameres::crate_record(db, krate))).0
            });
            (krate, Seed { modules, record, built: None })
        })
        .collect();
    tracing::info!(
        target: "cordial::def_map",
        crates,
        modules,
        recorded,
        "the modules the cells of a restored state hold, and what the maps of the workspace's crates were made from, taken before the first map is made in this process"
    );
    *kept.1.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(seeded);
}

/// The modules `krate` had in the cells of a restored state, once: the map made now says what changed against them.
pub(crate) fn take_seed(db: &dyn SourceDatabase, krate: Crate) -> Option<FxHashMap<ModuleId, Arc<ModuleData>>> {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    // The data of the modules is decoded here, for the crate whose map is being made, and for no other.
    let seed = kept.1.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_mut().and_then(|seeds| seeds.remove(&krate))?;
    Some(seed.modules.into_iter().map(|(module, data)| (module, Arc::clone(data.arc()))).collect())
}

/// The address of the item tree of `file` as `krate` has it.
fn tree_address(db: &dyn SourceDatabase, file: crate::EditionedFileId, krate: Crate) -> usize {
    std::ptr::from_ref(file_item_tree(db, file.into(), krate)) as usize
}

/// What the item tree of `file` as `krate` has holds, as a hash that means the same in every process.
fn tree_hash(db: &dyn SourceDatabase, file: crate::HirFileId, krate: Crate) -> u64 {
    crate::item_tree::file_item_tree_stamp(db, crate::item_tree::FileItemTreeKey::new(db, file, krate))
}

/// A module said by its crate and its path from the root, so that a line of the log names it.
#[tracing::instrument(level = "trace", skip(db))]
fn said_module(db: &dyn SourceDatabase, module: ModuleId) -> String {
    let mut names = Vec::new();
    let mut at = module;
    while let Some(parent) = at.containing_module_inside_def_map(db) {
        names.push(at.name_or_empty(db).as_str().to_owned());
        at = *parent;
    }
    names.push("crate".to_owned());
    names.reverse();
    format!("{} of {}", names.join("::"), super::crate_label(module.krate(db)))
}

/// The names the scope of a module holds, sorted, for the log.
#[tracing::instrument(level = "trace", skip(db))]
fn said_names(db: &dyn SourceDatabase, module: ModuleId) -> Vec<String> {
    let mut names: Vec<String> = module
        .def_map(db)
        .try_module_data(db, module)
        .map(|data| data.scope.entries().map(|(name, _)| name.as_str().to_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// What the module of another crate holds now, by the address of its data: `None` when it is gone.
pub(crate) fn external_address(db: &dyn SourceDatabase, module: ModuleId) -> Option<usize> {
    if salsa::Database::existence(db, salsa::plumbing::AsId::as_id(&module)) != salsa::Existence::Exists {
        return None;
    }
    module.def_map(db).try_module_data(db, module).map(|data| std::ptr::from_ref(data) as usize)
}

/// What the module of another crate holds now, by a hash of its data: `None` when it is gone.
fn external_hash(db: &dyn SourceDatabase, module: ModuleId) -> Option<u64> {
    use hir_expand::stable::{StableCx, StableHash as _};
    if salsa::Database::existence(db, salsa::plumbing::AsId::as_id(&module)) != salsa::Existence::Exists {
        return None;
    }
    let data = module.def_map(db).try_module_data(db, module)?;
    let mut cx = StableCx::new(db);
    data.stable_hash(&mut cx);
    Some(cx.finish().hash)
}

/// What the module of another crate holds now, in the way `was` says it: `None` when it is gone.
fn external_stamp(db: &dyn SourceDatabase, module: ModuleId, was: Stamp) -> Option<Stamp> {
    match was {
        Stamp::Address(_) => external_address(db, module).map(Stamp::Address),
        Stamp::Hash(_) => external_hash(db, module).map(Stamp::Hash),
    }
}

/// Keep `map`, which `krate` made, for the next one.
pub(crate) fn remember(
    db: &dyn SourceDatabase,
    krate: Crate,
    map: &Arc<DefMap>,
    modules: FxHashMap<ModuleId, Arc<ModuleData>>,
    reads: Reads,
    diagnostics: FxHashMap<ModuleId, Vec<super::diagnostics::DefDiagnostic>>,
    read: Externals,
) {
    let mut reads = reads;
    reads.locals.extend(read.local.iter().flat_map(|(reader, modules)| modules.iter().map(move |module| (*reader, *module))));
    tracing::info!(
        target: "cordial::def_map",
        modules_that_read_other_crates = read.by_module.len() as u64,
        read_for_no_module = read.unattributed.len() as u64,
        "what a map read of other crates"
    );
    let snapshot = |module: ModuleId| (module, Stamp::Address(external_address(db, module).unwrap_or(0)));
    let mut externals: FxHashMap<ModuleId, Vec<(ModuleId, Stamp)>> = read
        .by_module
        .into_iter()
        .map(|(reader, modules)| (reader, modules.into_iter().map(snapshot).collect()))
        .collect();
    externals.extend(reads.carried_externals.iter().map(|(reader, read)| (*reader, read.clone())));
    let unattributed: Vec<(ModuleId, Stamp)> = read.unattributed.into_iter().map(snapshot).collect();
    let mut read_hashes: FxHashMap<ModuleId, u64> = FxHashMap::default();
    for &(module, stamp) in externals.values().flatten().chain(&unattributed) {
        read_hashes.entry(module).or_insert_with(|| {
            let hash = match stamp {
                // Carried from a record: what the map that read it found.
                Stamp::Hash(hash) => hash,
                Stamp::Address(_) => external_hash(db, module).unwrap_or(0),
            };
            tracing::debug!(
                target: "cordial::def_map",
                reader = %super::crate_label(krate),
                module = %said_module(db, module),
                hash,
                carried = matches!(stamp, Stamp::Hash(_)),
                names = ?said_names(db, module),
                "a map read a module of another crate, which holds this"
            );
            hash
        });
    }
    let mut paths = FxHashMap::default();
    for &id in modules.keys() {
        let mut names = Vec::new();
        let mut at = id;
        while let Some(parent) = at.containing_module_inside_def_map(db) {
            names.push(at.name_or_empty(db));
            at = *parent;
        }
        let own = id.name_or_empty(db);
        names.reverse();
        let path = format!(
            "crate::{}",
            names.iter().map(|name| name.as_str().to_owned()).collect::<Vec<_>>().join("::")
        );
        paths.insert(id, (path, own));
    }
    let mut trees = FxHashMap::default();
    for data in modules.values() {
        if let Some(file) = data.definition_source_file_id().file_id() {
            let file_id = file.file_id(db);
            trees.entry(file_id).or_insert_with(|| reads.carried_trees.get(&file_id).copied().unwrap_or_else(|| Stamp::Address(tree_address(db, file, krate))));
        }
    }
    let mut macros = FxHashMap::default();
    for data in modules.values() {
        let inherited = data.parent.and_then(|parent| modules.get(&parent)).map(|parent| &**parent);
        if let Some(file) = data.definition_source_file_id().file_id()
            && super::shared::defines_macro(data, inherited)
        {
            macros.insert(file.file_id(db), macro_stamp(db, file, krate));
        }
    }
    let built = Built { reads, externals, unattributed, read_hashes, paths, diagnostics, root: map.root, modules, trees, macros };
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(krate, std::sync::Arc::new(built));
    // What a restored state held of the crate is what this map replaces.
    if let Some(seeds) = kept.1.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_mut() {
        seeds.remove(&krate);
    }
}

/// What the map `krate` made last was made from, as a state saves it. A crate that made no map in this process and has no state to take one from says nothing.
pub(crate) fn record_of_last_map(db: &dyn SourceDatabase, krate: Crate) -> Record {
    match recall(db, krate) {
        Some(built) => built.record(db, krate),
        None => Record {
            root: crate::nameres::crate_def_map(db, krate).root_module_id(),
            files: Vec::new(),
            unresolved: Vec::new(),
            globs: Vec::new(),
            locals: Vec::new(),
            externals: Vec::new(),
            unattributed: Vec::new(),
            diagnostics: Vec::new(),
            macros: Vec::new(),
        },
    }
}

/// Forget every crate's map, as a process that was restored from a saved state has none: its cells are there, from the
/// state, and nothing remembers the maps they were made from.
#[cfg(test)]
pub(crate) fn forget_all(db: &dyn SourceDatabase) {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
    *kept.1.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// What `krate` made last, if it made anything in this database.
pub(crate) fn recall(db: &dyn SourceDatabase, krate: Crate) -> Option<std::sync::Arc<Built>> {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    if let Some(built) = kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&krate).cloned() {
        return Some(built);
    }
    // A process that took up a saved state has no map of its own yet: what the state held of the crate's map is what it was made from.
    let mut seeds = kept.1.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let seed = seeds.as_mut()?.get_mut(&krate)?;
    if seed.built.is_none() {
        let record = Arc::clone(seed.record.as_ref()?);
        let modules = seed.modules.iter().map(|(module, data)| (*module, Arc::clone(data.arc()))).collect();
        seed.built = Some(std::sync::Arc::new(Built::from_record(db, &record, modules)));
    }
    seed.built.clone()
}

impl Built {
    /// The map a saved state held, as what it was made of: the modules the cells hold, and what its record says.
    fn from_record(db: &dyn SourceDatabase, record: &Record, modules: FxHashMap<ModuleId, Arc<ModuleData>>) -> Self {
        let mut paths = FxHashMap::default();
        for &id in modules.keys() {
            let mut names = Vec::new();
            let mut at = id;
            while let Some(parent) = at.containing_module_inside_def_map(db) {
                names.push(at.name_or_empty(db));
                at = *parent;
            }
            let own = id.name_or_empty(db);
            names.reverse();
            let path = format!("crate::{}", names.iter().map(|name| name.as_str().to_owned()).collect::<Vec<_>>().join("::"));
            paths.insert(id, (path, own));
        }
        let mut trees = FxHashMap::default();
        for (file, hash) in &record.files {
            if let Some(file) = file.file_id() {
                trees.insert(file.file_id(db), Stamp::Hash(*hash));
            }
        }
        let read_hashes = record.externals.iter().flat_map(|(_, read)| read.iter().copied()).chain(record.unattributed.iter().copied()).collect();
        Self {
            read_hashes,
            reads: Reads {
                unresolved: record.unresolved.iter().copied().collect(),
                globs: record.globs.clone(),
                locals: record.locals.clone(),
                external_changed: Default::default(),
                carried_externals: FxHashMap::default(),
                carried_trees: FxHashMap::default(),
            },
            externals: record
                .externals
                .iter()
                .map(|(reader, read)| (*reader, read.iter().map(|(module, hash)| (*module, Stamp::Hash(*hash))).collect()))
                .collect(),
            unattributed: record.unattributed.iter().map(|(module, hash)| (*module, Stamp::Hash(*hash))).collect(),
            paths,
            diagnostics: record.diagnostics.iter().map(|(module, said)| (*module, said.clone())).collect(),
            root: record.root,
            modules,
            trees,
            macros: record.macros.iter().filter_map(|(file, stamp)| Some((file.file_id()?.file_id(db), *stamp))).collect(),
        }
    }

    /// What this map was made from, as a state saves it: the stamps of what it read, as hashes.
    fn record(&self, db: &dyn SourceDatabase, krate: Crate) -> Record {
        tracing::info!(
            target: "cordial::cache",
            modules = self.modules.len() as u64,
            externals = self.externals.len() as u64,
            unattributed = self.unattributed.len() as u64,
            "the record of a map is about to be made from what it read"
        );
        let hash_of = |module: ModuleId| self.read_hashes.get(&module).copied().unwrap_or(0);
        let mut files: Vec<(crate::HirFileId, u64)> = Vec::new();
        let mut seen = rustc_hash::FxHashSet::default();
        for data in self.modules.values() {
            let Some(file) = data.definition_source_file_id().file_id() else { continue };
            if seen.insert(file) {
                files.push((file.into(), tree_hash(db, file.into(), krate)));
            }
        }
        files.sort_by_key(|(file, _)| format!("{file:?}"));
        tracing::info!(target: "cordial::cache", files = files.len() as u64, "the trees of the files a map was made from are hashed");
        let mut unresolved: Vec<ModuleId> = self.reads.unresolved.iter().copied().collect();
        unresolved.sort();
        let mut externals: Vec<(ModuleId, Vec<(ModuleId, u64)>)> = self
            .externals
            .iter()
            .map(|(reader, read)| (*reader, read.iter().map(|(module, _)| (*module, hash_of(*module))).collect()))
            .collect();
        externals.sort_by_key(|(reader, _)| *reader);
        let unattributed = self.unattributed.iter().map(|(module, _)| (*module, hash_of(*module))).collect();
        let mut diagnostics: Vec<_> = self.diagnostics.iter().map(|(module, said)| (*module, said.clone())).collect();
        diagnostics.sort_by_key(|(module, _)| *module);
        Record {
            root: self.root,
            files,
            unresolved,
            globs: self.reads.globs.clone(),
            locals: self.reads.locals.clone(),
            externals,
            unattributed,
            diagnostics,
            macros: {
                let mut macros: Vec<(crate::HirFileId, u64)> = self
                    .modules
                    .values()
                    .filter_map(|data| data.definition_source_file_id().file_id())
                    .filter_map(|file| Some((file.into(), *self.macros.get(&file.file_id(db))?)))
                    .collect();
                macros.sort_by_key(|(file, _)| format!("{file:?}"));
                macros.dedup();
                macros
            },
        }
    }

    /// Whether anything read for no module in particular is not what it was.
    pub(crate) fn unattributed_changed(&self, db: &dyn SourceDatabase) -> bool {
        let _looking_back = LookingBack::new();
        self.unattributed.iter().any(|(module, was)| external_stamp(db, *module, *was) != Some(*was))
    }

    /// The modules that read a module of another crate that is not what it was. Reading it again is what keeps the
    /// map's dependence on it, for a module that is taken and does not read it.
    pub(crate) fn read_what_changed(&self, db: &dyn SourceDatabase) -> rustc_hash::FxHashSet<ModuleId> {
        let _looking_back = LookingBack::new();
        self.externals
            .iter()
            .filter(|(reader, read)| {
                let changed = read.iter().find(|(module, was)| external_stamp(db, *module, *was) != Some(*was));
                if let Some((module, was)) = changed {
                    tracing::debug!(
                        target: "cordial::def_map",
                        reader = %said_module(db, **reader),
                        module = %said_module(db, *module),
                        was = ?was,
                        now = ?external_stamp(db, *module, *was),
                        names = ?said_names(db, *module),
                        "a module of another crate that a module read is not what it was"
                    );
                }
                changed.is_some()
            })
            .map(|(reader, _)| *reader)
            .collect()
    }

    /// The modules of the map that the item trees of the files that changed no longer declare, with everything
    /// under them: a module vanishes only when the module that declared it is in a file whose tree changed, and
    /// that tree says which it still declares.
    pub(crate) fn no_longer_declared(
        &self,
        db: &dyn SourceDatabase,
        krate: Crate,
        changed: &rustc_hash::FxHashSet<FileId>,
    ) -> rustc_hash::FxHashSet<ModuleId> {
        let mut gone = rustc_hash::FxHashSet::default();
        for (&id, data) in &self.modules {
            let Some(file) = data.definition_source_file_id().file_id() else { continue };
            if !changed.contains(&file.file_id(db)) {
                continue;
            }
            let tree = file_item_tree(db, file.into(), krate);
            let still = tree.declared_modules(&self.inline_path(id)).unwrap_or_default();
            for (name, &child) in &data.children {
                if !still.contains(name) {
                    self.subtree_into(child, &mut gone);
                }
            }
        }
        gone
    }

    /// The names of the inline modules from the module that owns its file down to `id`.
    fn inline_path(&self, id: ModuleId) -> Vec<hir_expand::name::Name> {
        let mut names = Vec::new();
        let mut at = id;
        while let Some(data) = self.modules.get(&at) {
            if !matches!(data.origin, crate::nameres::ModuleOrigin::Inline { .. }) {
                break;
            }
            if let Some((_, own)) = self.paths.get(&at) {
                names.push(own.clone());
            }
            match data.parent {
                Some(parent) => at = parent,
                None => break,
            }
        }
        names.reverse();
        names
    }

    fn subtree_into(&self, module: ModuleId, into: &mut rustc_hash::FxHashSet<ModuleId>) {
        let mut pending = vec![module];
        while let Some(module) = pending.pop() {
            if into.insert(module)
                && let Some(data) = self.modules.get(&module)
            {
                pending.extend(data.children.values().copied());
            }
        }
    }

    /// The files of the map whose item tree is not the one the map was made from.
    pub(crate) fn changed_files(
        &self,
        db: &dyn SourceDatabase,
        krate: Crate,
    ) -> rustc_hash::FxHashSet<FileId> {
        let mut changed = rustc_hash::FxHashSet::default();
        for data in self.modules.values() {
            let Some(file) = data.definition_source_file_id().file_id() else { continue };
            let made_from = self.trees.get(&file.file_id(db)).copied();
            // The tree of a file a state saved is told by its hash, which keeps the memo that holds what the lowering of it read and does not lower it again when nothing it read changed.
            let now = match made_from {
                Some(Stamp::Hash(_)) => Stamp::Hash(tree_hash(db, file.into(), krate)),
                _ => Stamp::Address(tree_address(db, file, krate)),
            };
            if made_from != Some(now) {
                changed.insert(file.file_id(db));
            }
        }
        changed
    }
}

/// What a flipped crate's map was, saved so that the next process can make the same flip from it: the record of what it was made from, the ids of its modules, and the data of
/// those that are not the ordinary map's (the others are taken from the ordinary map when it is installed).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlippedMap {
    krate: Crate,
    record: Record,
    present: Vec<ModuleId>,
    changed: Vec<(ModuleId, ModuleData)>,
}

impl FlippedMap {
    /// The crate whose map it is.
    #[must_use]
    pub fn krate(&self) -> Crate {
        self.krate
    }

    /// How many modules differ from the ordinary map's, and how many the map has.
    #[must_use]
    pub fn sizes(&self) -> (usize, usize) {
        (self.changed.len(), self.present.len())
    }
}

/// The modules a crate's map had before its flips, as they are held: what a flipped map is compared with when it is saved, and made of when it is installed.
#[derive(Debug, Clone, Default)]
pub struct OrdinaryModules(FxHashMap<ModuleId, Arc<ModuleData>>);

/// The modules of `krate`'s map as it was last made in this process (or as the state it was restored from held them): the ordinary map, when asked before the flips.
pub fn ordinary_modules(db: &dyn SourceDatabase, krate: Crate) -> OrdinaryModules {
    OrdinaryModules(recall(db, krate).map(|built| built.modules.clone()).unwrap_or_default())
}

/// The map `krate` made last, as the flip that made it, for the next process to make the same flip from. Asked when the flip's map is the last the crate made.
pub fn capture_flipped_map(db: &dyn SourceDatabase, krate: Crate, ordinary: &OrdinaryModules) -> Option<FlippedMap> {
    let built = recall(db, krate)?;
    let mut present: Vec<ModuleId> = built.modules.keys().copied().collect();
    present.sort();
    let changed = built
        .modules
        .iter()
        .filter(|(module, data)| ordinary.0.get(*module).is_none_or(|was| !Arc::ptr_eq(was, data) && **was != ***data))
        .map(|(module, data)| (*module, ModuleData::clone(data)))
        .collect();
    Some(FlippedMap { krate, record: built.record(db, krate), present, changed })
}

/// Say that the map of the flipped crate is `map` until the crate makes its next: the modules that nothing it was made of has changed are taken from it and not made again.
/// What the keys say changed is still said against the map the database holds the memos of, which is the ordinary one. Returns whether it could be installed.
pub fn install_flipped_map(db: &dyn SourceDatabase, map: &FlippedMap, ordinary: &OrdinaryModules) -> bool {
    let changed: FxHashMap<ModuleId, &ModuleData> = map.changed.iter().map(|(module, data)| (*module, data)).collect();
    let mut modules = FxHashMap::default();
    for &module in &map.present {
        let data = match changed.get(&module) {
            Some(data) => Arc::new(ModuleData::clone(data)),
            None => match ordinary.0.get(&module) {
                Some(data) => Arc::clone(data),
                None => return false,
            },
        };
        modules.insert(module, data);
    }
    let built = std::sync::Arc::new(Built::from_record(db, &map.record, modules));
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    kept.2.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(map.krate, built);
    true
}

/// The map installed for `krate`, once: the next map of the crate takes from it.
pub(crate) fn take_reuse_source(db: &dyn SourceDatabase, krate: Crate) -> Option<std::sync::Arc<Built>> {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    kept.2.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&krate)
}

/// A pass of flips begins: the modules each of `crates` has now are the ordinary build's, which the flipped maps are compared with and made of.
pub fn begin_flip_pass(db: &dyn SourceDatabase, crates: &[Crate]) {
    let ordinary: FxHashMap<Crate, OrdinaryModules> = crates.iter().map(|krate| (*krate, ordinary_modules(db, *krate))).collect();
    let before: FxHashMap<Crate, std::sync::Arc<Built>> = crates.iter().filter_map(|krate| Some((*krate, recall(db, *krate)?))).collect();
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    let mut flips = kept.3.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    flips.ordinary = ordinary;
    flips.before = before;
}

/// A pass of flips is over and the ordinary memos are put back: so is the map each crate had made last. The memos are put back without the maps being made again, and the
/// last a crate made was a flip's: what a state records of it, and what the next map takes from, would be the flip's.
#[tracing::instrument(level = "debug", skip(db))]
pub fn end_flip_pass(db: &dyn SourceDatabase) {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    let before = std::mem::take(&mut kept.3.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).before);
    tracing::info!(target: "cordial::def_map", crates = before.len() as u64, "the maps the crates had before the flips are the last they made again");
    kept.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).extend(before);
}

/// A context's flip is made: the map each of `crates` made is kept as the context's, for the next process to make the same flip from. Returns how many were kept.
pub fn capture_flipped_maps(db: &dyn SourceDatabase, context: &str, crates: &[Crate]) -> usize {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    let (ordinary, before) = {
        let mut flips = kept.3.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (std::mem::take(&mut flips.ordinary), flips.before.clone())
    };
    // Whether the map the crate has now read of other crates what the ordinary build's did not.
    let reads_differ = |krate: Crate| recall(db, krate).zip(before.get(&krate)).is_some_and(|(now, before)| now.read_hashes != before.read_hashes);
    let maps: Vec<FlippedMap> = crates
        .iter()
        .filter_map(|krate| capture_flipped_map(db, *krate, ordinary.get(krate)?))
        // A crate whose map the flip did not change, in what it holds or in what it read, has nothing to be kept: the ordinary build's is what it flips from. One whose
        // modules are what they were and that read another crate's as the flip has it is kept for what it read, or the next process compares what the flip reads with
        // what the ordinary build read, and collects the crate again.
        .filter(|map| !map.changed.is_empty() || map.present.len() != ordinary.get(&map.krate).map_or(0, |was| was.0.len()) || reads_differ(map.krate))
        .collect();
    let count = maps.len();
    let mut flips = kept.3.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    flips.ordinary = ordinary;
    if count > 0 {
        flips.maps.insert(context.to_owned(), maps);
    }
    count
}

/// A context's flip is about to be made: the maps an earlier process made of it are the maps its crates make it from. Returns how many were installed, and how many were kept.
pub fn install_flipped_maps(db: &dyn SourceDatabase, context: &str) -> (usize, usize) {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    let (maps, ordinary) = {
        let flips = kept.3.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (flips.maps.get(context).cloned().unwrap_or_default(), flips.ordinary.clone())
    };
    let installed = maps.iter().filter(|map| ordinary.get(&map.krate).is_some_and(|ordinary| install_flipped_map(db, map, ordinary))).count();
    (installed, maps.len())
}

/// Every context's flipped maps, for a state to keep.
pub fn export_flipped_maps(db: &dyn SourceDatabase) -> std::collections::BTreeMap<String, Vec<FlippedMap>> {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    kept.3.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).maps.clone()
}

/// Take up the flipped maps a state kept.
pub fn import_flipped_maps(db: &dyn SourceDatabase, maps: std::collections::BTreeMap<String, Vec<FlippedMap>>) {
    let kept = salsa::plumbing::extension::<Previous, _>(db);
    kept.3.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).maps = maps;
}
