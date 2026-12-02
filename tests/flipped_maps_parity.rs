//! What a run says when it makes its flips from the maps an earlier run kept is what a run that made them itself says.
//!
//! The maps a flip made are saved with the state and installed at the next flip in of the same context, so that what only the context declares is not made again. A wrong answer
//! would be silent: these compare, after nothing changed, after a file the context declares changed, and after one is taken away, the facts the contexts say of the functions of a
//! run on a saved state with those of a run on a state of nothing, over the same files.

use cordial::{BasicQuery, CfgPlanning, CrateIr, CrateTarget, IrView, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::path::{Path, PathBuf};

fn kani() -> SemanticContextKey {
    SemanticContextKey::enabling(["kani"])
}

fn creusot() -> SemanticContextKey {
    SemanticContextKey::enabling(["creusot"])
}

/// The files of a crate that has two contexts, each declaring a module of its own, macro calls that only one of them makes, and a function the ordinary build has that they both call.
fn files(extra_proof: bool, creusot_calls: usize) -> Vec<(&'static str, String)> {
    let mut proofs = String::from("pub fn proof() -> u32 { crate::helper() }\npub fn another() -> u32 { proof() + 1 }\n");
    if extra_proof {
        proofs.push_str("pub fn third() -> u32 { another() + proof() }\n");
    }
    vec![
        (
            "src/lib.rs",
            "pub mod made;\n#[cfg(kani)]\npub mod proofs;\n#[cfg(creusot)]\npub mod specs;\n#[macro_export]\nmacro_rules! make { ($n:ident) => { pub struct $n; impl $n { pub fn get(&self) -> u32 { 1 } } }; }\npub fn helper() -> u32 { 1 }\n"
                .to_owned(),
        ),
        ("src/made.rs", "#[cfg(kani)]\ncrate::make!(MadeA);\n#[cfg(kani)]\ncrate::make!(MadeB);\n".to_owned()),
        ("src/proofs.rs", proofs),
        (
            "src/specs.rs",
            format!("pub fn spec() -> u32 {{ crate::helper() + {creusot_calls} }}\n"),
        ),
    ]
}

fn write(root: &Path, files: &[(&'static str, String)]) -> Result<Vec<PathBuf>> {
    std::fs::write(root.join("Cargo.toml"), "[package]\nname='parity'\nversion='0.1.0'\nedition='2024'\n[workspace]\n").into_diagnostic()?;
    let mut paths = Vec::new();
    for (path, text) in files {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(&file, text).into_diagnostic()?;
        paths.push(file);
    }
    Ok(paths)
}

/// What the contexts say of each function, by name: its facts in each context and the functions it calls in each, in an order that does not depend on the run.
fn what_the_contexts_say(graph: &CrateIr) -> Result<Vec<String>> {
    let mut said = Vec::new();
    for node in graph.nodes_matching(&BasicQuery::items()) {
        let Some(name) = node.weight().name() else { continue };
        let mut contexts: Vec<String> = graph
            .semantic_context_functions(node.id())
            .into_diagnostic()?
            .iter()
            .map(|entry| format!("{}: {:?}", entry.context(), entry.function().calls().iter().map(|call| call.callee().clone()).collect::<Vec<_>>()))
            .collect();
        contexts.sort();
        let mut children: Vec<String> = [kani(), creusot()]
            .iter()
            .flat_map(|context| {
                graph.context_children(node.id(), context).into_iter().filter_map(move |child| {
                    graph.nodes_matching(&BasicQuery::items()).into_iter().find(|found| found.id() == child).and_then(|found| found.weight().name().clone()).map(|child| format!("{context} -> {child}"))
                })
            })
            .collect();
        children.sort();
        said.push(format!("{name} | {contexts:?} | {children:?}"));
    }
    said.sort();
    Ok(said)
}

fn run(root: &Path, paths: &[PathBuf], saved: Option<cordial::SavedState>) -> Result<Vec<String>> {
    let options = SemanticCargoOptions::default().with_cfg_contexts(vec![kani(), creusot()]).with_cfg_planning(CfgPlanning::Explicit);
    let graph = SourceDatabase::load_saved(root, &options, saved).into_diagnostic()?.project(&CrateTarget::new("parity", root), paths).into_diagnostic()?;
    what_the_contexts_say(&graph)
}

/// What a run says over `files`, with nothing saved before it.
fn cold(files: &[(&'static str, String)]) -> Result<Vec<String>> {
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    let paths = write(root.path(), files)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    run(root.path(), &paths, Some(cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?))
}

/// What the run after says, on the state a run over `before` saved, once `after` is written over the files.
fn restored(before: &[(&'static str, String)], after: &[(&'static str, String)]) -> Result<Vec<String>> {
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    let paths = write(root.path(), before)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    run(root.path(), &paths, Some(saved.clone()))?;
    write(root.path(), after)?;
    run(root.path(), &paths, Some(saved))
}

#[test]
fn the_run_after_one_that_changed_nothing_says_what_a_run_on_nothing_says() -> Result<()> {
    let same = files(false, 0);
    let said = restored(&same, &same)?;
    assert_eq!(said, cold(&same)?);
    assert!(said.iter().any(|line| line.starts_with("proof ") && line.contains("+kani -> helper")), "not vacuous: the context's functions call the ordinary one: {said:#?}");
    assert!(said.iter().any(|line| line.starts_with("spec ") && line.contains("+creusot -> helper")), "and so does the other context's: {said:#?}");
    Ok(())
}

#[test]
fn a_function_added_to_a_module_only_one_context_declares_is_said_by_the_run_after() -> Result<()> {
    let (before, after) = (files(false, 0), files(true, 0));
    let said = restored(&before, &after)?;
    assert_eq!(said, cold(&after)?);
    assert!(said.iter().any(|line| line.starts_with("third ")), "not vacuous: the function that was added is said: {said:#?}");
    Ok(())
}

#[test]
fn a_function_taken_from_a_module_only_one_context_declares_is_no_longer_said_by_the_run_after() -> Result<()> {
    let (before, after) = (files(true, 0), files(false, 0));
    let said = restored(&before, &after)?;
    assert_eq!(said, cold(&after)?);
    assert!(!said.iter().any(|line| line.starts_with("third ")), "not vacuous: the function that was taken is not said: {said:#?}");
    Ok(())
}

#[test]
fn a_change_to_the_other_contexts_module_is_said_and_does_not_disturb_the_first() -> Result<()> {
    let (before, after) = (files(false, 0), files(false, 5));
    let said = restored(&before, &after)?;
    assert_eq!(said, cold(&after)?);
    Ok(())
}

/// The files above, with a context function that calls `extra` of what a macro call in another file makes.
fn calling_extra(files: &[(&'static str, String)]) -> Vec<(&'static str, String)> {
    files
        .iter()
        .map(|(path, text)| (*path, if *path == "src/proofs.rs" { format!("{text}pub fn asks() -> u32 {{ crate::made::MadeA.extra() }}\n") } else { text.clone() }))
        .collect()
}

/// The files with a macro that makes one method more: what every call of it makes, in a file the edit does not touch.
fn with_a_method_more(files: &[(&'static str, String)]) -> Vec<(&'static str, String)> {
    files
        .iter()
        .map(|(path, text)| (*path, text.replace("pub fn get(&self) -> u32 { 1 } }", "pub fn get(&self) -> u32 { 1 } pub fn extra(&self) -> u32 { 2 } }")))
        .collect()
}

#[test]
fn a_method_a_macro_comes_to_make_is_said_by_the_run_after_for_calls_in_a_file_that_did_not_change() -> Result<()> {
    let before = calling_extra(&files(false, 0));
    let after = with_a_method_more(&before);
    assert_ne!(before, after, "not vacuous: the macro is edited");
    let said = restored(&before, &after)?;
    assert_eq!(said, cold(&after)?);
    assert!(said.iter().any(|line| line.starts_with("asks ") && line.contains("extra")), "not vacuous: the call of the method the macro comes to make is said: {said:#?}");
    Ok(())
}

/// What a call makes in the module itself is in the module's scope, which the map holds: a macro that comes to make a function there is a map that has to be collected again,
/// whether the macro's file changed in nothing but the macro or had another item added beside it, which is what makes the file a changed one to the map.
fn a_function_the_macro_comes_to_make_is_said(beside: &str) -> Result<()> {
    let before: Vec<(&'static str, String)> = files(false, 0)
        .into_iter()
        .map(|(path, text)| (path, if path == "src/proofs.rs" { format!("{text}pub fn asks() -> u32 {{ crate::made::free() }}\n") } else { text }))
        .collect();
    let after: Vec<(&'static str, String)> = before
        .iter()
        .map(|(path, text)| {
            let edited = text.replace("pub fn get(&self) -> u32 { 1 } } }; }", "pub fn get(&self) -> u32 { 1 } } pub fn free() -> u32 { 2 } }; }");
            (*path, if edited == *text { edited } else { edited + beside })
        })
        .collect();
    assert_ne!(before, after, "not vacuous: the macro is edited");
    let said = restored(&before, &after)?;
    assert_eq!(said, cold(&after)?);
    assert!(said.iter().any(|line| line.starts_with("asks ") && line.contains("free")), "not vacuous: the call of the function the macro comes to make is said: {said:#?}");
    Ok(())
}

#[test]
fn a_function_a_macro_comes_to_make_in_the_module_of_the_call_is_said_by_the_run_after() -> Result<()> {
    a_function_the_macro_comes_to_make_is_said("")
}

#[test]
fn a_function_a_macro_comes_to_make_is_said_when_its_file_had_an_item_added_too() -> Result<()> {
    a_function_the_macro_comes_to_make_is_said("pub const BESIDE: u32 = 1;\n")
}
