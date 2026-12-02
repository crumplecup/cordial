//! The impls a context declares are not the impls of the ordinary build, and a goal the ordinary build solves must not reach them.
//!
//! The save after the flips verifies the persisted memos on the ordinary state again. A function of one crate that solves goals over a trait of another, which a module only
//! a context of the other declares implements for the types the ordinary build has impls for too, goes through the impls of the other crate; one of the module, which the
//! ordinary map does not have, is a module that is not in the map it is looked up in.

use cordial::{BasicQuery, CfgPlanning, CrateIr, CrateTarget, IrView, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::{Path, PathBuf};

fn kani() -> SemanticContextKey {
    SemanticContextKey::enabling(["kani"])
}

/// The files of a crate that uses another's trait, and the other: it implements the trait for a struct, a primitive and a reference, and its one context declares a module that
/// implements it for more.
fn files(bump: usize) -> Vec<(&'static str, String)> {
    let many: String = (0..20).map(|n| format!("pub fn many_{n}() -> u32 {{ 1u8.area() + 2u32.area() + (&3u8).name() + {n} }}\n")).collect();
    vec![
        ("dep/Cargo.toml", "[package]\nname='dep'\nversion='0.1.0'\nedition='2024'\n".to_owned()),
        (
            "dep/src/lib.rs",
            format!(
                "pub trait Shape {{ fn area(&self) -> u32; fn extra(&self) -> u32 {{ {bump} }} }}\n\
                 pub struct Sq;\n\
                 impl Shape for Sq {{ fn area(&self) -> u32 {{ 1 }} }}\n\
                 impl Shape for u32 {{ fn area(&self) -> u32 {{ *self }} }}\n\
                 impl<T: Shape> Shape for &T {{ fn area(&self) -> u32 {{ (**self).area() }} }}\n\
                 pub trait Named {{ fn name(&self) -> u32; }}\n\
                 impl<T: Shape> Named for T {{ fn name(&self) -> u32 {{ self.area() }} }}\n\
                 pub fn total<T: Shape>(t: &T) -> u32 {{ t.area() }}\n\
                 #[cfg(kani)]\npub mod witness;\n"
            ),
        ),
        (
            "dep/src/witness.rs",
            "pub struct Circle;\n\
             impl crate::Shape for Circle { fn area(&self) -> u32 { 3 } }\n\
             impl crate::Shape for u8 { fn area(&self) -> u32 { 5 } }\n\
             pub mod nested { pub struct Tri; impl crate::Shape for Tri { fn area(&self) -> u32 { 4 } } impl crate::Shape for i64 { fn area(&self) -> u32 { 2 } } }\n\
             pub fn prove() -> u32 { crate::total(&Circle) + crate::total(&nested::Tri) + 1u32.area() }\n"
                .to_owned(),
        ),
        (
            "src/lib.rs",
            format!(
                "use dep::{{Named, Shape}};\n\
                 pub fn go() -> u32 {{ dep::total(&dep::Sq) + dep::total(&5u32) + 7u32.area() + 3u32.name() + (&&dep::Sq).name() + {bump} }}\n\
                 pub fn again() -> u32 {{ go() + 2u32.name() }}\n\
                 #[cfg(kani)]\npub fn harness() -> u32 {{ dep::witness::prove() + go() }}\n{many}"
            ),
        ),
    ]
}

fn write(root: &Path, files: &[(&'static str, String)]) -> Result<Vec<PathBuf>> {
    std::fs::write(root.join("Cargo.toml"), "[package]\nname='impls'\nversion='0.1.0'\nedition='2024'\n[workspace]\nmembers=['dep']\n[dependencies]\ndep={path='dep'}\n")
        .into_diagnostic()?;
    let mut paths = Vec::new();
    for (path, text) in files {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(&file, text).into_diagnostic()?;
        if path.ends_with(".rs") && !path.starts_with("dep/") {
            paths.push(file);
        }
    }
    Ok(paths)
}

fn names(graph: &CrateIr) -> Vec<String> {
    let mut said: Vec<String> = graph.nodes_matching(&BasicQuery::items()).iter().filter_map(|node| node.weight().name().clone()).collect();
    said.sort();
    said
}

fn run(root: &Path, paths: &[PathBuf], saved: cordial::SavedState) -> Result<Vec<String>> {
    let options = SemanticCargoOptions::default().with_cfg_contexts(vec![kani()]).with_cfg_planning(CfgPlanning::Explicit);
    let graph = SourceDatabase::load_saved(root, &options, Some(saved)).into_diagnostic()?.project(&CrateTarget::new("impls", root), paths).into_diagnostic()?;
    Ok(names(&graph))
}

#[test]
fn a_run_that_flips_a_context_with_impls_of_its_own_saves_without_looking_them_up_in_the_ordinary_map() -> Result<()> {
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    let paths = write(root.path(), &files(0))?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let first = run(root.path(), &paths, saved.clone())?;
    assert!(first.iter().any(|name| name == "harness"), "not vacuous: the context's function is said: {first:?}");
    write(root.path(), &files(1))?;
    let second = run(root.path(), &paths, saved)?;
    assert!(second.iter().any(|name| name == "harness"), "and after the edit: {second:?}");
    Ok(())
}
