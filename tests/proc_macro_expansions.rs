//! Proc-macro expansions live in RA's persisted queries. Reloading equal inputs attaches
//! a live expander without rerunning it; changed inputs must expand again.

use ra_ap_cfg::CfgOptions;
use ra_ap_hir_def::{ModuleDefId, nameres::crate_def_map, signatures::FunctionSignature};
use ra_ap_hir_expand::{
    change::ChangeWithProcMacros,
    intern::Symbol,
    proc_macro::{
        ProcMacro, ProcMacroExpander, ProcMacroExpansionError, ProcMacroKind, ProcMacrosBuilder,
    },
    tt::TopSubtree,
};
use ra_ap_ide_db::{
    RootDatabase,
    base_db::{
        AbsPathBuf, Crate, CrateGraphBuilder, CrateName, CrateOrigin, CrateWorkspaceData,
        DependencyBuilder, Env, FileId, FileSet, SourceDatabase, SourceRoot, TargetKind, VfsPath,
    },
};
use ra_ap_span::{Edition, Span};
use salsa::Database;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Debug)]
struct Identity {
    identity: &'static str,
    calls: Arc<AtomicUsize>,
}

impl ProcMacroExpander for Identity {
    fn expand(
        &self,
        _db: &dyn SourceDatabase,
        subtree: &TopSubtree,
        _attrs: Option<&TopSubtree>,
        _env: &Env,
        _def_site: Span,
        _call_site: Span,
        _mixed_site: Span,
        _current_dir: String,
    ) -> Result<TopSubtree, ProcMacroExpansionError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(subtree.clone())
    }
    fn eq_dyn(&self, other: &dyn ProcMacroExpander) -> bool {
        other.identity() == Some(self.identity)
    }
    fn identity(&self) -> Option<&str> {
        Some(self.identity)
    }
}

#[derive(Clone, Copy, Debug)]
enum Changed {
    Nothing,
    Dylib,
    Environment,
    Directory,
    Tokens,
    Spans,
}

fn load(db: &mut RootDatabase, changed: Changed, calls: Arc<AtomicUsize>) -> Crate {
    let mut graph = CrateGraphBuilder::default();
    let mut change = ChangeWithProcMacros::default();
    let mut files = FileSet::default();
    let mut roots = Vec::new();
    for raw in 0..2 {
        let file = FileId::from_raw(raw);
        files.insert(file, VfsPath::new_virtual_path(format!("/{raw}/lib.rs")));
        let text = if raw == 0 {
            "#[proc_macro] pub fn identity(input: TokenStream) -> TokenStream { input }"
        } else {
            match changed {
                Changed::Tokens => "macros::identity!(pub fn different() {});",
                Changed::Spans => "macros::identity!(\n\npub fn generated() {});",
                _ => "macros::identity!(pub fn generated() {});",
            }
        };
        change.change_file(file, Some(text.to_owned()));
        let mut env = Env::default();
        env.set(
            "VERSION",
            if matches!(changed, Changed::Environment) {
                "2"
            } else {
                "1"
            },
        );
        roots.push(
            graph.add_crate_root(
                file,
                Edition::CURRENT,
                None,
                None,
                CfgOptions::default(),
                None,
                env,
                CrateOrigin::Local {
                    repo: None,
                    name: None,
                },
                Vec::new(),
                TargetKind::Lib {
                    is_proc_macro: raw == 0,
                },
                triomphe::Arc::new(AbsPathBuf::assert(
                    if matches!(changed, Changed::Directory) {
                        "/elsewhere"
                    } else {
                        "/work"
                    }
                    .into(),
                )),
                triomphe::Arc::new(CrateWorkspaceData {
                    target: Err("fixture has no target".into()),
                    toolchain: None,
                }),
            ),
        );
    }
    graph
        .add_dep(
            roots[1],
            DependencyBuilder::new(CrateName::new("macros").unwrap(), roots[0]),
        )
        .unwrap();
    let mut macros = ProcMacrosBuilder::default();
    macros.insert(
        roots[0],
        Ok(vec![ProcMacro {
            name: Symbol::intern("identity"),
            kind: ProcMacroKind::Bang,
            expander: Arc::new(Identity {
                identity: if matches!(changed, Changed::Dylib) {
                    "identity-v2"
                } else {
                    "identity-v1"
                },
                calls,
            }),
            disabled: false,
        }]),
    );
    change.set_roots(vec![SourceRoot::new_local(files)]);
    change.set_crate_graph(graph);
    change.set_proc_macros(macros);
    change.apply(db);
    ra_ap_ide_db::base_db::all_crates(db)
        .iter()
        .copied()
        .find(|krate| krate.data(db).root_file_id == FileId::from_raw(1))
        .unwrap()
}

fn names(db: &RootDatabase, krate: Crate) -> Vec<String> {
    crate_def_map(db, krate)
        .modules()
        .flat_map(|(_, module)| module.scope.declarations())
        .filter_map(|def| match def {
            ModuleDefId::FunctionId(id) => {
                Some(FunctionSignature::of(db, id).name.as_str().to_owned())
            }
            _ => None,
        })
        .collect()
}

fn restored(changed: Changed) {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut first = RootDatabase::default();
    let krate = load(&mut first, Changed::Nothing, calls.clone());
    assert_eq!(names(&first, krate), ["generated"]);
    assert!(
        calls.load(Ordering::SeqCst) > 0,
        "the cold run expands the call"
    );
    let files = first.files().dump();
    let crates = first.crates_map().dump();
    let bytes = rmp_serde::to_vec(&<dyn Database>::as_serialize(&mut first)).unwrap();
    let mut second = RootDatabase::empty();
    <dyn Database>::deserialize(
        &mut second,
        &mut rmp_serde::Deserializer::new(bytes.as_slice()),
    )
    .unwrap();
    second.files().restore(files);
    second.crates_map().restore(crates);
    <dyn Database>::init_view_casters(&second);
    let before = calls.load(Ordering::SeqCst);
    let krate = load(&mut second, changed, calls.clone());
    assert_eq!(
        names(&second, krate),
        [if matches!(changed, Changed::Tokens) {
            "different"
        } else {
            "generated"
        }]
    );
    let after = calls.load(Ordering::SeqCst);
    if matches!(changed, Changed::Nothing) {
        assert_eq!(after, before, "equal inputs reuse the saved expansion");
    } else {
        assert!(
            after > before,
            "{changed:?} must invalidate the saved expansion"
        );
    }
}

#[test]
fn equal_inputs_reuse_the_persisted_expansion() {
    restored(Changed::Nothing);
}

#[test]
fn changed_inputs_do_not_reuse_the_persisted_expansion() {
    for changed in [
        Changed::Dylib,
        Changed::Environment,
        Changed::Directory,
        Changed::Tokens,
        Changed::Spans,
    ] {
        restored(changed);
    }
}
