//! A map made again takes from the one before only what has not changed, however the allocator places what is made again.
//!
//! The allocator of this target gives a freed block of an item tree's size to the next that asks for one, which any allocator may: whether a tree made again is where one
//! that was dropped was is the allocator's choice, and here it is always so.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;

use ra_ap_cfg::CfgOptions;
use ra_ap_hir_def::item_tree::{ItemTree, file_item_tree};
use ra_ap_hir_def::nameres::crate_def_map;
use ra_ap_hir_expand::intern::Symbol;
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{AbsPathBuf, Crate, CrateGraphBuilder, CrateOrigin, CrateWorkspaceData, Env, FileChange, FileSet, SourceRoot, VfsPath};
use ra_ap_ide_db::span::{Edition, FileId};
use salsa::Setter;

/// The freed blocks of an item tree's layout, the last freed first.
struct Again(Mutex<([usize; 512], usize)>);

impl Again {
    fn is_a_tree(layout: Layout) -> bool {
        layout == Layout::new::<ItemTree>()
    }
}

// SAFETY: A block is the system's, given out once at a time: one that is kept here was freed with the layout it is given out for.
unsafe impl GlobalAlloc for Again {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if Self::is_a_tree(layout) {
            let mut kept = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if kept.1 > 0 {
                kept.1 -= 1;
                return kept.0[kept.1] as *mut u8;
            }
        }
        // SAFETY: The caller's layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if Self::is_a_tree(layout) {
            let mut kept = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let at = kept.1;
            if at < kept.0.len() {
                kept.0[at] = block as usize;
                kept.1 += 1;
                return;
            }
        }
        // SAFETY: The block is the system's, of this layout.
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Again = Again(Mutex::new(([0; 512], 0)));

/// A crate of `lib.rs`, which declares the module `m`, and `m.rs`.
fn crate_of(module: &str) -> (RootDatabase, Crate) {
    let mut db = RootDatabase::default();
    let mut graph = CrateGraphBuilder::default();
    let mut set = FileSet::default();
    let mut change = FileChange::default();
    for (id, (name, text)) in [("lib.rs", "pub mod m;\n"), ("m.rs", module)].iter().enumerate() {
        let file = FileId::from_raw(u32::try_from(id).expect("two files"));
        set.insert(file, VfsPath::new_virtual_path(format!("/{name}")));
        change.change_file(file, Some((*text).to_owned()));
    }
    let root = graph.add_crate_root(
        FileId::from_raw(0),
        Edition::CURRENT,
        None,
        None,
        CfgOptions::default(),
        None,
        Env::default(),
        CrateOrigin::Local { repo: None, name: None },
        Vec::new(),
        ra_ap_ide_db::base_db::TargetKind::Lib { is_proc_macro: false },
        triomphe::Arc::new(AbsPathBuf::assert("/".into())),
        triomphe::Arc::new(CrateWorkspaceData { target: Err("fixture has no target".into()), toolchain: None }),
    );
    change.set_roots(vec![SourceRoot::new_local(set)]);
    change.set_crate_graph(graph);
    let crates = change.apply(&mut db).expect("the change applies");
    let krate = crates[&root];
    (db, krate)
}

/// How many items the map says the module `m` declares.
fn declared_in_m(db: &RootDatabase, krate: Crate) -> usize {
    crate_def_map(db, krate).modules().map(|(_, module)| module.scope.declarations().count()).last().expect("the module")
}

/// Where the item tree of `m.rs` is, made if it is not.
fn tree_of_m(db: &RootDatabase, krate: Crate) -> usize {
    let file = crate_def_map(db, krate).modules().filter_map(|(_, module)| module.origin.file_id()).last().expect("the file of the module");
    std::ptr::from_ref(file_item_tree(db, file.into(), krate)) as usize
}

fn enabling(atoms: &[&str]) -> CfgOptions {
    let mut cfg = CfgOptions::default();
    for atom in atoms {
        cfg.insert_atom(Symbol::intern(atom));
    }
    cfg
}

#[test]
#[tracing::instrument(level = "debug")]
fn a_module_whose_tree_is_made_again_where_the_one_the_map_read_was_is_made_again_too() {
    let (mut db, krate) = crate_of("pub fn f() {}\n#[cfg(kani)]\npub fn harness() {}\n#[cfg(other)]\npub fn another() {}\n");
    assert_eq!(declared_in_m(&db, krate), 1);
    let file = crate_def_map(&db, krate).modules().filter_map(|(_, module)| module.origin.file_id()).last().expect("the file of the module");
    krate.set_cfg_options(&mut db).to(enabling(&["kani"]));
    assert_eq!(declared_in_m(&db, krate), 2, "not vacuous: the map reads what the atom adds");
    let read_by_the_map = tree_of_m(&db, krate);
    // The tree alone is made again for each write, and the map is not asked for: the tree the map read is dropped, and after these writes the allocator places a tree where
    // it was.
    let mut made_again = 0;
    for atoms in [&["other"][..], &[], &["other"], &[]] {
        krate.set_cfg_options(&mut db).to(enabling(atoms));
        made_again = std::ptr::from_ref(file_item_tree(&db, file.into(), krate)) as usize;
    }
    assert_eq!(made_again, read_by_the_map, "not vacuous: the tree of the ordinary cfg is where the one the map read was");
    assert_eq!(declared_in_m(&db, krate), 1, "the module was taken from the map before, which had the atom's item");
}
