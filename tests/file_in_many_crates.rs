//! What a function in a file that many crates include depends on does not grow with how many include it.
//!
//! Every integration test of cordial includes `tests/support`, so a function there is in 359 crates, and its lookup was saved as depending
//! on three persisted queries of each (the crate's definition map, its modules by file and its includes): 1,077 edges for a memo of a
//! value 27 bytes long, 130,000 for 120 memos of which 4,800 were distinct. Of the crates a file is in only the first gives the module
//! the lookup takes, and the others were read for nothing and then saved, restored and verified as dependencies.

use cordial::{CfgPlanning, CrateTarget, SemanticCargoOptions, SourceDatabase, StoreLayout};
use tracing_subscriber::Layer as _;
use miette::{IntoDiagnostic, Result};

/// A crate with `tests` integration tests, each of which includes one support file that has two functions.
fn workspace(tests: usize) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    let write = |path: &str, text: String| -> Result<()> {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).into_diagnostic()?;
        std::fs::write(path, text).into_diagnostic()
    };
    write("Cargo.toml", "[package]\nname='host'\nversion='0.1.0'\nedition='2024'\n[workspace]\n".to_owned())?;
    write("src/lib.rs", "pub fn host() {}\n".to_owned())?;
    write("shared/support.rs", "pub fn first() {}\npub fn second() { first(); }\n".to_owned())?;
    for test in 0..tests {
        write(
            &format!("tests/t{test}.rs"),
            "#[path = \"../shared/support.rs\"]\nmod support;\n#[test]\nfn it_works() { support::second(); }\n".to_owned(),
        )?;
    }
    Ok(root)
}

/// How many edges the saved lookups of definitions keep of their own, and how many lookups there are, as a run of the project saved them.
fn saved(tests: usize, query: &str) -> Result<(u64, u64)> {
    let root = workspace(tests)?;
    let state = tempfile::tempdir().into_diagnostic()?;
    let saved = cordial::testing::state_with_base(&state.path().join("analysis-state")).into_diagnostic()?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let store = StoreLayout::from_root(root.path().join("store"), "specimen".to_owned());
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let before = cordial::read_run_metrics(&store);
    let mut session = SourceDatabase::load_saved(root.path(), &options, Some(saved)).into_diagnostic()?;
    let mut paths = vec![root.path().join("src/lib.rs"), root.path().join("shared/support.rs")];
    paths.extend((0..tests).map(|test| root.path().join(format!("tests/t{test}.rs"))));
    session.project(&CrateTarget::new("host", root.path()), &paths).into_diagnostic()?;
    cordial::write_run_metrics(&store).into_diagnostic()?;
    let after = cordial::read_run_metrics(&store);
    let counted = |name: &str| after.values().get(name).copied().unwrap_or(0).saturating_sub(before.values().get(name).copied().unwrap_or(0));
    Ok((counted(&format!("persistence.{query}.own_edges")), counted(&format!("persistence.{query}.memos"))))
}

#[test]
fn a_function_in_a_file_that_many_crates_include_depends_on_the_first_of_them() -> Result<()> {
    cordial::init_tracing();
    // The lookup of a definition, and what is read of a function's own body, are saved apart: both read the crates a file is in.
    for query in ["resolved", "direct_facts", "file_items"] {
        // What a run counted is what it and the runs before it did: each run's own is the difference.
        let (a, b, c) = (2, 5, 8);
        let (own_a, memos_a) = saved(a, query)?;
        let (own_ab, memos_ab) = saved(b, query)?;
        let (own_abc, memos_abc) = saved(c, query)?;
        let (own_b, memos_b) = (own_ab - own_a, memos_ab - memos_a);
        let (own_c, memos_c) = (own_abc - own_ab, memos_abc - memos_ab);
        assert!(memos_a > 0 && memos_b > 0 && memos_c > 0, "{query}: not vacuous: {memos_a}, {memos_b} and {memos_c} saved");
        // What a crate adds is its entry point and the memos of the support file under its name: the same whatever the other crates are, when a
        // memo depends on the first crate that has the file. When it depends on each, adding the ninth costs more than the third.
        let per_crate = |own: u64, from: usize, to: usize| own as f64 / (to - from) as f64;
        let (second, third) = (per_crate(own_b, a, b), per_crate(own_c, b, c));
        tracing::info!(target: "cordial::specimen", query, second, third, "what a crate adds to the saved memos, going from a few crates to more");
        assert!(
            third <= second * 1.05,
            "{query}: own/memos a={own_a}/{memos_a} b={own_b}/{memos_b} c={own_c}/{memos_c}; a crate adds {second:.1} edges going from {a} to {b} crates and {third:.1} going from {b} to {c}: each saved memo depends on every crate"
        );
    }
    Ok(())
}

/// The `reads` of each lookup of a definition that was made, by its description, as the lookup says them.
#[derive(Clone, Default)]
struct Lookups(std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Lookups {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Fields(Option<String>, Option<String>);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                match field.name() {
                    "description" => self.0 = Some(format!("{value:?}")),
                    "reads" => self.1 = Some(format!("{value:?}")),
                    _ => {}
                }
            }
        }
        if event.metadata().target() != "cordial::semantic::resolve" {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        if let (Some(description), Some(reads)) = (fields.0, fields.1) {
            self.0.lock().expect("a lock").push((description, reads));
        }
    }
}

/// How many crates' modules a lookup read, from what it says it read.
fn crates_read(reads: &str) -> usize {
    reads
        .split_whitespace()
        .find_map(|read| read.strip_prefix("crate_modules_in_file="))
        .and_then(|count| count.parse().ok())
        .unwrap_or(0)
}

/// A function in a test's own file is in one crate: the lookup of it asks for that crate, and not the crates of its source root one after another
/// until it reaches it (the ninth of nine test crates is nine lookups, and cordial's three hundred and fifty-ninth is that many).
#[test]
fn the_lookup_of_a_function_in_a_crates_root_file_asks_for_that_crate() -> Result<()> {
    use tracing_subscriber::layer::SubscriberExt;
    cordial::init_tracing();
    let tests = 9;
    let root = workspace(tests)?;
    let options = SemanticCargoOptions::default().with_cfg_planning(CfgPlanning::Explicit);
    let lookups = Lookups::default();
    // A layer that keeps these events and nothing else: what a test of the events of a run reads them with.
    let subscriber = tracing_subscriber::registry().with(lookups.clone().with_filter(tracing_subscriber::filter::Targets::new().with_target("cordial::semantic::resolve", tracing::Level::DEBUG)));
    let mut session = SourceDatabase::load_saved(root.path(), &options, None).into_diagnostic()?;
    let mut paths = vec![root.path().join("src/lib.rs"), root.path().join("shared/support.rs")];
    paths.extend((0..tests).map(|test| root.path().join(format!("tests/t{test}.rs"))));
    tracing::subscriber::with_default(subscriber, || session.project(&CrateTarget::new("host", root.path()), &paths)).into_diagnostic()?;
    let seen = lookups.0.lock().expect("a lock").clone();
    let own: Vec<(String, usize)> = seen
        .iter()
        .filter(|(description, _)| description.contains("fn it_works"))
        .map(|(description, reads)| (description.clone(), crates_read(reads)))
        .collect();
    assert!(own.len() >= tests, "not vacuous: {} lookups of a test's own function: {own:?}", own.len());
    let most = own.iter().map(|(_, crates)| *crates).max().unwrap_or(0);
    assert!(most <= 2, "a lookup in a test's own file read the modules of {most} crates: {own:?}");
    Ok(())
}
