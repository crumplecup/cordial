//! After an edit to one crate of a workspace, the flips run nothing for the size of a crate the edit did not touch.
//!
//! The crate that is not touched has the shapes amenable has: a macro that expands to impls inside a `const _` block, as derives do, functions whose attribute a cfg
//! takes off, a module only a context declares, and integration tests with a helper for each module, which the leaf pass reads. The measure is the growth: the same edit with more modules in the
//! crate that is not touched.

// Whole cordial runs over a sysroot: `just test-slow`, or the features without `quick`.
#![cfg(not(feature = "quick"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SemanticContextKey, SourceDatabase};
use miette::{IntoDiagnostic, Result};

/// A workspace of `base`, with `modules` modules, and `app`, which depends on it: the paths of each crate's files.
fn workspace(modules: usize) -> Result<(tempfile::TempDir, Vec<PathBuf>, Vec<PathBuf>)> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: &str| -> Result<PathBuf> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap_or(root.path())).into_diagnostic()?;
        std::fs::write(&path, text).into_diagnostic()?;
        Ok(path)
    };
    write("Cargo.toml", "[workspace]\nmembers=['base','app']\nresolver='3'\n")?;
    write("base/Cargo.toml", "[package]\nname='base'\nversion='0.1.0'\nedition='2024'\n")?;
    write("app/Cargo.toml", "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nbase={path='../base'}\n")?;
    let mut library = String::from(
        "#[macro_export]\nmacro_rules! derived { ($n:ident) => { pub struct $n(pub u32); const _: () = { impl $n { pub fn get(&self) -> u32 { self.0 } } impl Clone for $n { fn clone(&self) -> Self { $n(self.0) } } }; }; }\n#[cfg(kani)]\npub mod proofs;\n",
    );
    let mut base = Vec::new();
    for module in 0..modules {
        library.push_str(&format!("pub mod m{module};\n"));
        base.push(write(
            &format!("base/src/m{module}.rs"),
            &format!("crate::derived!(T{module});\n#[cfg_attr(not(kani), tracing::instrument)]\npub fn f{module}(value: &T{module}) -> u32 {{ value.clone().get() }}\n"),
        )?);
    }
    base.push(write("base/src/lib.rs", &library)?);
    base.push(write("base/src/proofs.rs", "pub fn harness() -> u32 { crate::m0::f0(&crate::m0::T0(1)) }\n")?);
    // The integration test and a helper for each module, in files of its own that are no test targets: what the leaf pass reads grows with the crate.
    base.push(write("base/tests/reads.rs", "mod support;\n#[test]\nfn reads() { assert_eq!(support::s0::helper0(), 1); }\n")?);
    let mut support = String::new();
    for module in 0..modules {
        support.push_str(&format!("pub mod s{module};\n"));
        base.push(write(
            &format!("base/tests/support/s{module}.rs"),
            &format!("pub fn helper{module}() -> u32 {{ base::m{module}::f{module}(&base::m{module}::T{module}({module})) }}\n"),
        )?);
    }
    base.push(write("base/tests/support/mod.rs", &support)?);
    let app = vec![
        write("app/src/lib.rs", "pub mod uses;\n")?,
        write("app/src/uses.rs", "#[cfg_attr(not(kani), tracing::instrument)]\npub fn first() -> u32 { base::m0::f0(&base::m0::T0(1)) }\n")?,
        write("app/tests/calls.rs", "#[test]\nfn calls() { assert_eq!(app::uses::first(), 1); }\n")?,
    ];
    Ok((root, base, app))
}

/// What the runs of this process have executed so far in the regions of the flips, by region and query.
fn executed_in_the_flips(store: &cordial::StoreLayout) -> Result<BTreeMap<String, u64>> {
    cordial::write_run_metrics(store).into_diagnostic()?;
    Ok(cordial::read_run_metrics(store)
        .values()
        .iter()
        .filter(|(name, _)| name.ends_with(".executions"))
        .filter_map(|(name, count)| {
            let name = name.strip_prefix("segment_executed.")?.strip_suffix(".executions")?;
            ["projection_contexts_", "projection_leaves_", "projection_finish_flips_", "projection_editionedfileid_"]
                .iter()
                .any(|region| name.starts_with(region))
                .then(|| (name.to_owned(), *count))
        })
        .collect())
}

/// What the flips, and the parses of the whole projection, of the run after an edit to `app` execute, with `modules` modules in `base`.
fn run_after_an_edit_to_the_app(modules: usize) -> Result<BTreeMap<String, u64>> {
    cordial::init_tracing();
    let (root, base, app) = workspace(modules)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let store = cordial::StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(CfgPlanning::Explicit);
    let run = |root: &Path| -> Result<()> {
        let mut session = SourceDatabase::load_saved(root, &options, Some(saved.clone())).into_diagnostic()?;
        session.more_targets_follow(true);
        session.project(&CrateTarget::new("base", root.join("base")), &base).into_diagnostic()?;
        session.more_targets_follow(false);
        session.project(&CrateTarget::new("app", root.join("app")), &app).into_diagnostic()?;
        Ok(())
    };
    run(root.path())?;
    // Once more with nothing changed, so that what the first run alone does is not counted against the edit.
    run(root.path())?;
    let before = executed_in_the_flips(&store)?;
    let edited = root.path().join("app/src/uses.rs");
    let mut text = std::fs::read_to_string(&edited).into_diagnostic()?;
    text.push_str("pub const EDIT: u32 = 1;\n");
    std::fs::write(&edited, text).into_diagnostic()?;
    run(root.path())?;
    Ok(executed_in_the_flips(&store)?
        .into_iter()
        .map(|(name, count)| {
            let ran = count.saturating_sub(before.get(&name).copied().unwrap_or(0));
            (name, ran)
        })
        .filter(|(_, ran)| *ran > 0)
        .collect())
}

#[test]
fn an_edit_to_one_crate_runs_nothing_for_the_size_of_another_it_did_not_touch() -> Result<()> {
    let few = run_after_an_edit_to_the_app(3)?;
    let many = run_after_an_edit_to_the_app(9)?;
    assert!(!few.is_empty(), "not vacuous: the flips of the run after the edit execute something");
    // And the run as a whole parses nothing more. What the worker threads run is counted for the whole projection and not for a step of it.
    let parses: Vec<String> = many
        .iter()
        .filter(|(name, _)| name.starts_with("projection_editionedfileid_"))
        .filter(|(name, with_many)| **with_many > few.get(*name).copied().unwrap_or(0))
        .map(|(name, with_many)| format!("{name}: {} -> {with_many}", few.get(name).copied().unwrap_or(0)))
        .collect();
    assert!(parses.is_empty(), "the run after parses more for the crate it did not touch:\n{}", parses.join("\n"));
    let mut grew: Vec<(u64, String)> = many
        .iter()
        .filter(|(name, _)| !name.starts_with("projection_editionedfileid_"))
        .filter_map(|(name, &with_many)| {
            let with_few = few.get(name).copied().unwrap_or(0);
            (with_many > with_few).then(|| (with_many - with_few, format!("{name}: {with_few} -> {with_many}")))
        })
        .collect();
    grew.sort_by_key(|(more, _)| std::cmp::Reverse(*more));
    let total = |ran: &BTreeMap<String, u64>| ran.values().sum::<u64>();
    assert!(
        grew.is_empty(),
        "the run after executes more with more modules in the crate it did not touch ({} with 3, {} with 9):\n{}",
        total(&few),
        total(&many),
        grew.iter().map(|(_, line)| line.as_str()).collect::<Vec<_>>().join("\n")
    );
    Ok(())
}
