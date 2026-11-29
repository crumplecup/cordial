//! What verifying the persisted memos before a save has to run again. A memo is saved as valid now, so the ones that are out of date
//! are walked once more; nothing they read has changed, so nothing should run again. The state is saved from the ordinary build,
//! before the cfg contexts flip it, so every memo is current and there is nothing to walk: before the keys the per-file queries are
//! made with were immortal, and when a save came after the flips, every context's input writes aged them out and it ran them again.

use cordial::{
    CfgPlanning, CrateTarget, LiveLayer, MetricsLayer, SavedState, SemanticCargoOptions,
    SemanticContextKey, SourceDatabase, StoreLayout, live_filter, metrics_filter_with,
};
use miette::{IntoDiagnostic, Result};
use tracing_subscriber::{Layer, layer::SubscriberExt};

const FILES: usize = 4;

/// What the fixture workspace has beyond a library with gated code.
#[derive(Clone, Copy, Default)]
struct Setup {
    /// A procedural macro crate, and a derive from it on a type in each module.
    macros: bool,
    /// An integration test binary, which the leaf pass reads under the `test` cfg.
    tests: bool,
    /// A second package of the workspace that depends on the first and has gates of its own.
    member: bool,
}

/// What Salsa said about inputs written and memos found out of date, counted by what they were.
#[derive(Default, Clone)]
struct Writes(
    std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, u64>>>,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Writes {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let target = event.metadata().target();
        if target != "salsa::write"
            && target != "salsa::stale"
            && target != "cordial::milestones"
            && target != "salsa::explain"
            && target != "salsa::function::execute"
        {
            return;
        }
        #[derive(Default)]
        struct Fields(std::collections::BTreeMap<&'static str, String>);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.insert(
                    field.name(),
                    format!("{value:?}").trim_matches('"').to_owned(),
                );
            }
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        let get = |name: &str| fields.0.get(name).cloned().unwrap_or_default();
        if target == "salsa::function::execute" {
            // "name(args): executing query": counted by name, for what a fixture exercised.
            let message = get("message");
            if let Some(name) = message.split('(').next()
                && let Ok(mut counts) = self.0.lock()
            {
                *counts.entry(format!("exec {name}")).or_default() += 1;
            }
            return;
        }
        if target == "salsa::explain" {
            if let Ok(mut order) = self.1.lock() {
                order.push(format!("explain {} via {}", get("ingredient"), get("path")));
            }
            return;
        }
        if target == "cordial::milestones" {
            if let Ok(mut order) = self.1.lock() {
                order.push(format!("-- {}", get("phase")));
            }
            return;
        }
        let name = if target == "salsa::write" {
            format!(
                "write {}.{} [{}]",
                get("input"),
                get("field"),
                get("durability")
            )
        } else {
            format!("stale {} <- {}", get("memo"), get("changed"))
        };
        if let Ok(mut order) = self.1.lock() {
            order.push(name.clone());
        }
        if let Ok(mut counts) = self.0.lock() {
            *counts.entry(name).or_default() += 1;
        }
    }
}

fn module(index: usize, contexts: usize, macros: bool) -> String {
    // Constructs the per-file queries look at: types, a trait and its impl, derives, an error type,
    // panics and printing, a macro, a closure, a test module, a constant.
    let mut text = format!(
        "use std::fmt;\n\
         #[derive(Debug, Clone, PartialEq)]\n\
         pub struct Widget{index} {{ pub size: u32 }}\n\
         #[derive(Debug)]\n\
         pub enum Failure{index} {{ Missing, Broken(String) }}\n\
         impl fmt::Display for Failure{index} {{\n\
             fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {{ write!(f, \"failure\") }}\n\
         }}\n\
         impl std::error::Error for Failure{index} {{}}\n\
         pub trait Shape{index} {{ fn area(&self) -> u32; fn describe(&self) -> String {{ format!(\"{{}}\", self.area()) }} }}\n\
         impl Shape{index} for Widget{index} {{ fn area(&self) -> u32 {{ self.size * 2 }} }}\n\
         impl Widget{index} {{ pub fn new() -> Self {{ Self {{ size: 0 }} }} }}\n\
         macro_rules! twice{index} {{ ($e:expr) => {{ $e + $e }}; }}\n\
         pub const LIMIT{index}: u32 = 10;\n\
         pub fn helper{index}() -> Widget{index} {{ Widget{index}::new() }}\n\
         pub fn risky{index}(value: Option<u32>) -> Result<u32, Failure{index}> {{\n\
             let doubled = value.map(|v| twice{index}!(v));\n\
             println!(\"{{:?}}\", doubled);\n\
             if doubled.is_none() {{ return Err(Failure{index}::Missing); }}\n\
             Ok(doubled.unwrap())\n\
         }}\n\
         pub fn fails{index}(text: &str) -> u32 {{ text.parse::<u32>().expect(\"a number\") }}\n\
         #[cfg(test)]\n\
         mod tests{index} {{ #[test] fn adds() {{ assert_eq!(1 + 1, 2); }} }}\n"
    );
    if macros {
        text.push_str(&format!(
            "#[derive(macros::Hello)]\npub struct Derived{index};\n"
        ));
    }
    for context in 0..contexts {
        text.push_str(&format!(
            "#[cfg(c{context})]\npub fn gated_{index}_{context}() -> Widget{index} {{ helper{index}() }}\n"
        ));
    }
    text
}

/// A derive that adds a function, so that expanding it matters, in a crate of its own.
const MACROS: &str = r#"
extern crate proc_macro;
use proc_macro::TokenStream;

#[proc_macro_derive(Hello)]
pub fn hello(_input: TokenStream) -> TokenStream {
    "pub fn hello_generated() {}".parse().expect("valid items")
}
"#;

fn fixture(contexts: usize, setup: Setup) -> Result<tempfile::TempDir> {
    let Setup {
        macros,
        tests,
        member,
    } = setup;
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir_all(root.path().join("src")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        format!(
            "[package]\nname='grown'\nversion='0.1.0'\nedition='2024'\n{}[workspace]\n",
            if macros {
                "[dependencies]\nmacros = { path = 'macros' }\n"
            } else {
                ""
            }
        ),
    )
    .into_diagnostic()?;
    if macros {
        std::fs::create_dir_all(root.path().join("macros/src")).into_diagnostic()?;
        std::fs::write(
            root.path().join("macros/Cargo.toml"),
            "[package]\nname='macros'\nversion='0.1.0'\nedition='2024'\n[lib]\nproc-macro=true\n",
        )
        .into_diagnostic()?;
        std::fs::write(root.path().join("macros/src/lib.rs"), MACROS).into_diagnostic()?;
    }
    if tests {
        // An integration test binary: a leaf of the crate's graph, read under the `test` cfg and
        // under the contexts its own gates ask for, after the library's contexts.
        std::fs::create_dir_all(root.path().join("tests")).into_diagnostic()?;
        let mut text = String::from(
            "use grown::m0::helper0;\n#[test]\nfn calls_the_library() { let _ = helper0(); }\n",
        );
        for context in 0..contexts.min(3) {
            text.push_str(&format!(
                "#[cfg(c{context})]\n#[test]\nfn gated_{context}() {{ let _ = helper0(); }}\n"
            ));
        }
        std::fs::write(root.path().join("tests/leaf.rs"), text).into_diagnostic()?;
    }
    if member {
        // A package that builds on the first, with gates of its own and a call into it.
        std::fs::create_dir_all(root.path().join("extra/src")).into_diagnostic()?;
        std::fs::write(
            root.path().join("extra/Cargo.toml"),
            "[package]\nname='extra'\nversion='0.1.0'\nedition='2024'\n\
             [dependencies]\ngrown = { path = '..' }\n",
        )
        .into_diagnostic()?;
        let mut text = String::from("pub fn through() { let _ = grown::m1::helper1(); }\n");
        for context in 0..contexts.min(3) {
            text.push_str(&format!(
                "#[cfg(c{context})]\npub fn extra_{context}() {{ through(); }}\n"
            ));
        }
        std::fs::write(root.path().join("extra/src/lib.rs"), text).into_diagnostic()?;
    }
    let mods: String = (0..FILES).map(|i| format!("pub mod m{i};\n")).collect();
    std::fs::write(root.path().join("src/lib.rs"), mods).into_diagnostic()?;
    for index in 0..FILES {
        std::fs::write(
            root.path().join(format!("src/m{index}.rs")),
            module(index, contexts, macros),
        )
        .into_diagnostic()?;
    }
    Ok(root)
}

/// What the verification before the save did, and what there was to verify.
struct Verified {
    memos: u64,
    /// What verifying said of the persisted memos, in words.
    outcome: String,
    queries: u64,
    top: String,
    analysed: u64,
    /// The persisted queries that have memos.
    kinds: std::collections::BTreeSet<String>,
}

/// Project the fixture with a place to save, and say what the verification before the save did.
fn verification(contexts: usize) -> Result<Verified> {
    verification_seen(contexts, Setup::default(), &Writes::default())
}

fn verification_seen(contexts: usize, setup: Setup, writes: &Writes) -> Result<Verified> {
    let root = fixture(contexts, setup)?;
    let keys = (0..contexts)
        .map(|context| SemanticContextKey::enabling([format!("c{context}")]))
        .collect();
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(keys)
        .with_cfg_planning(CfgPlanning::Explicit);
    let saved = SavedState::at(root.path().join("state"));
    let subscriber = tracing_subscriber::registry()
        .with(MetricsLayer.with_filter(metrics_filter_with(false)))
        .with(LiveLayer.with_filter(live_filter()))
        .with(
            writes.clone().with_filter(
                tracing_subscriber::filter::Targets::new()
                    .with_target("salsa::write", tracing::Level::DEBUG)
                    .with_target("salsa::stale", tracing::Level::DEBUG)
                    .with_target("cordial::milestones", tracing::Level::DEBUG)
                    .with_target("salsa::explain", tracing::Level::DEBUG)
                    .with_target("salsa::function::execute", tracing::Level::INFO),
            ),
        );
    // Every file of the package, as a run projects them.
    let mut paths = vec![root.path().join("src/lib.rs")];
    paths.extend((0..FILES).map(|index| root.path().join(format!("src/m{index}.rs"))));
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        let mut session =
            SourceDatabase::load_saved(root.path(), &options, Some(saved)).into_diagnostic()?;
        session
            .project(&CrateTarget::new("grown", root.path()), &paths)
            .into_diagnostic()?;
        Ok(())
    })?;
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let metrics = cordial::read_run_metrics(&store);
    let value = |name: &str| metrics.values().get(name).copied().unwrap_or(0);
    let kinds = metrics
        .values()
        .iter()
        .filter(|(_, memos)| **memos > 0)
        .filter_map(|(name, _)| {
            name.strip_prefix("persistence.")?
                .strip_suffix(".memos")
                .map(str::to_owned)
        })
        .collect();
    let summed = |field: &str| -> u64 {
        metrics
            .values()
            .iter()
            .filter(|(name, _)| name.starts_with("persistence.") && name.ends_with(field))
            .map(|(_, count)| *count)
            .sum()
    };
    let outcome = format!(
        "{} memos persisted, {} already current, {} unchanged after walking, {} run again",
        summed(".memos"),
        summed(".already_current"),
        summed(".unchanged_after_walking"),
        summed(".changed_and_run_again")
    );
    let top = metrics
        .notes()
        .get("cache.verified.top")
        .cloned()
        .unwrap_or_default();
    Ok(Verified {
        memos: value("cache.verified.memos"),
        queries: value("cache.verified.queries"),
        top,
        outcome,
        analysed: value("milestones.cfg_context_entered.events"),
        kinds,
    })
}

#[test]
fn verifying_with_no_context_has_nothing_to_run_again() -> Result<()> {
    cordial::init_tracing();
    let verified = verification(0)?;
    assert_eq!(verified.analysed, 0);
    assert_eq!(
        (verified.memos, verified.queries),
        (0, 0),
        "[{}]",
        verified.top
    );
    Ok(())
}

/// The contexts a session goes through before it saves. Each one's input writes advance the
/// revision, so what an earlier context's per-file queries were made with must outlive them all.
const CONTEXTS: usize = 12;

/// The persisted queries this audits: the files' collectors, the definition maps, and the
/// per-function and per-crate facts. A fixture that stopped making their memos would stop
/// auditing them.
const AUDITED: &[&str] = &[
    "antipattern_facts_file",
    "architecture_file",
    "crate_local_def_map",
    "error_sites_file",
    "observability_file",
    "panic_scan_file",
    "persisted_evidence",
    "policy_file",
    "verus_file",
];

/// Everything at once: a derive, an integration test binary and a second package that builds on the
/// first, which is what a real workspace has.
#[test]
fn verifying_a_workspace_with_everything_makes_no_functions_evidence_again() -> Result<()> {
    cordial::init_tracing();
    let writes = Writes::default();
    let verified = verification_seen(
        CONTEXTS,
        Setup {
            macros: true,
            tests: true,
            member: true,
        },
        &writes,
    )?;
    assert!(
        writes
            .0
            .lock()
            .expect("a lock")
            .keys()
            .any(|name| name.starts_with("exec expand_proc_macro")),
        "a procedural macro was expanded, or this audits nothing"
    );
    // The state is saved from the ordinary build, before the contexts flip it (see `project_selection`), so every persisted memo is
    // current when the save verifies them, and verifying runs nothing: where a save that came after the flips found the file and
    // crate lists they changed and put back to make again. That the contexts were analysed (after the save) and that the memos
    // are there keeps this from being a run that did nothing.
    assert_eq!(verified.analysed, CONTEXTS as u64, "every context was analysed, or this audits a run that did not flip");
    assert_eq!(
        verified.queries, 0,
        "verifying the persisted memos before the save ran queries again: [{}]; {}; written and out of date: {:?}",
        verified.top,
        verified.outcome,
        writes.0.lock().expect("a lock")
    );
    for kind in AUDITED {
        assert!(
            verified.kinds.contains(*kind),
            "{kind} has no memos, so nothing audits it: {:?}",
            verified.kinds
        );
    }
    // What a flipped context wrote and put back is made again once by the save (a process has one value of each query, so the
    // lists and answers that differ between the ordinary build and the context are not the saved ones). What must not be is
    // the evidence of a function: the facts of the functions are not made again for it.
    for evidence in ["direct_facts", "function_evidence", "persisted_evidence", "collect_reachable"] {
        assert!(
            !verified.top.contains(evidence),
            "the save made the {evidence} of a function again: [{}]; out of date: {:?}",
            verified.top,
            writes.0.lock().expect("a lock")
        );
    }
    Ok(())
}
