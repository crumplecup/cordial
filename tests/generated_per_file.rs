//! What the files of a crate generated, one by one, is what the whole crate generated.
//!
//! A description of a derive's method or of what a macro wrapped is looked up first in what the file it is written in generated, which depends on the modules of that
//! file, and not on every definition of the crate as the whole crate's index does: an edit to one file made the index of a crate with 60,000 functions again, and
//! read the signature and the attributes of every one of them. The fingerprint a saved state depends on is made of the files' answers, so a definition that no
//! file says is one that would not make what read it run again.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SourceDatabase};
use miette::{IntoDiagnostic, Result};
use std::sync::{Arc, Mutex};

/// What a check said of a crate: of the functions it declares or of what it generated, from how many files, how many of it they said, how many the whole crate did, and how many the files left unsaid.
#[derive(Clone, Copy, Debug, Default)]
struct Check {
    of_functions: bool,
    files: u64,
    said: u64,
    whole: u64,
    unsaid: u64,
}

#[derive(Clone, Default)]
struct Checks(Arc<Mutex<Vec<Check>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Checks {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Fields(Check);
        impl tracing::field::Visit for Fields {
            fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                match field.name() {
                    "files" => self.0.files = value,
                    "said" => self.0.said = value,
                    "whole" => self.0.whole = value,
                    "unsaid" => self.0.unsaid = value,
                    _ => {}
                }
            }
            fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        }
        let target = event.metadata().target();
        if target == "cordial::semantic::generated_check" || target == "cordial::semantic::functions_check" {
            let mut fields = Fields(Check { of_functions: target.ends_with("functions_check"), ..Check::default() });
            event.record(&mut fields);
            self.0.lock().expect("a lock").push(fields.0);
        }
    }
}

#[test]
fn what_the_files_of_a_crate_generated_is_what_the_crate_did() -> Result<()> {
    use tracing_subscriber::{Layer, filter::Targets, layer::SubscriberExt};
    cordial::init_tracing();
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: &str| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")?;
    write(
        "src/lib.rs",
        "mod a;\nmod b;\ninclude!(\"gen.rs\");\n\
         macro_rules! make { ($n:ident) => { pub struct $n; impl $n { pub fn hello(&self) {} } pub fn helper() {} }; }\nmake!(Made);\n\
         macro_rules! modmaker { ($m:ident) => { pub mod $m { #[derive(Clone)] pub struct In; } }; }\nmodmaker!(generated_mod);\n\
         #[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]\npub struct Root(pub u8);\n",
    )?;
    write("src/gen.rs", "#[derive(Clone)]\npub struct FromInclude;\n")?;
    write("src/a.rs", "#[derive(Debug, Clone, PartialEq)]\npub struct A;\nmod inner {\n    #[derive(Clone)]\n    pub struct I;\n}\npub fn written() { let _ = A.clone(); }\n")?;
    write("src/b/mod.rs", "mod c;\n#[derive(Clone, Copy)]\npub struct B;\n")?;
    write("src/b/c.rs", "#[derive(Default)]\npub struct C;\nimpl Clone for C { fn clone(&self) -> Self { C } }\n")?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit).with_reuse_across_edits(true);
    let checks = Checks::default();
    let subscriber = tracing_subscriber::registry()
        .with(checks.clone().with_filter(Targets::new().with_target("cordial::semantic::generated_check", tracing::Level::DEBUG).with_target("cordial::semantic::functions_check", tracing::Level::DEBUG)))
        .with(cordial::tracing_fmt_layer());
    let paths: Vec<_> = ["src/lib.rs", "src/gen.rs", "src/a.rs", "src/b/mod.rs", "src/b/c.rs"].iter().map(|path| root.path().join(path)).collect();
    tracing::subscriber::with_default(subscriber, || {
        SourceDatabase::load_saved(root.path(), &options, Some(saved))
            .into_diagnostic()?
            .project(&CrateTarget::new("host", root.path()), &paths)
            .into_diagnostic()
    })?;
    let all = checks.0.lock().expect("a lock").clone();
    let functions: Vec<Check> = all.iter().copied().filter(|check| check.of_functions).collect();
    let seen: Vec<Check> = all.iter().copied().filter(|check| !check.of_functions).collect();
    assert!(
        !functions.is_empty() && functions.iter().all(|check| check.said == check.whole),
        "the functions the files declare are those the crate does: {functions:?}"
    );
    let host = seen.iter().max_by_key(|check| check.whole).copied().expect("the check was made of the crate");
    assert!(host.whole >= 10, "the crate generates what the derives and the macros make: {seen:?}");
    assert!(host.files >= 4, "the files of the crate are found: {seen:?}");
    assert_eq!(host.unsaid, 0, "{} of the {} definitions the crate generated are in no file's index: {seen:?}", host.unsaid, host.whole);
    Ok(())
}
