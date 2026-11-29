//! What a proc macro expanded to in an earlier run is taken again only for the input it was made for.
//!
//! A run that starts from a saved state starts with the expansions of the runs before it, so that the proc macro server is
//! not asked again for what it has been asked. Taking one for an input it was not made for would be a wrong expansion, so
//! an expansion is found again only when the whole input is equal: the dylib that expanded it (named by its identity, which
//! tells one build of a dylib from another), the environment and directory of the calling crate, the tokens and the spans.

use ra_ap_hir_expand::tt::{DelimSpan, TextRange, TextSize, TopSubtree};
use ra_ap_hir_expand::{
    ExpandResult, ProcMacroExpansions, ProcMacroInput, SavedExpansions, export_proc_macro_expansions,
    import_proc_macro_expansions,
};
use ra_ap_ide_db::base_db::Env;
use ra_ap_span::{Edition, EditionedFileId, FileId, Span, SpanAnchor, SyntaxContext, ROOT_ERASED_FILE_AST_ID};

#[salsa::db]
#[derive(Clone, Default)]
struct Db {
    storage: salsa::Storage<Self>,
}

#[salsa::db]
impl salsa::Database for Db {}

/// What differs between the input an expansion was made for and the one asked about.
#[derive(Clone, Copy)]
enum Next {
    /// The same input.
    NothingToSee,
    /// Another input, which must not find the expansion.
    SomethingToCatch(Catch),
}

#[derive(Clone, Copy)]
enum Catch {
    /// The dylib was built again.
    Dylib,
    /// The calling crate's environment is not what it was.
    Environment,
    /// The macro runs in another directory.
    Directory,
    /// The tokens are not what they were.
    Tokens,
    /// The tokens are the same and the spans are not (the file was edited above the item).
    Spans,
}

fn span(start: u32) -> Span {
    Span {
        range: TextRange::empty(TextSize::new(start)),
        anchor: SpanAnchor {
            file_id: EditionedFileId::new(FileId::from_raw(1), Edition::CURRENT),
            ast_id: ROOT_ERASED_FILE_AST_ID,
        },
        ctx: SyntaxContext::root(Edition::CURRENT),
    }
}

fn tokens(at: u32) -> TopSubtree {
    TopSubtree::empty(DelimSpan { open: span(at), close: span(at) })
}

fn environment(version: &str) -> Env {
    let mut env = Env::default();
    env.set("CARGO_PKG_VERSION", version);
    env
}

/// Marks an expansion, so that finding it again is told from finding another.
fn expansion() -> ExpandResult<TopSubtree> {
    ExpandResult::ok(tokens(77))
}

const DYLIB: &str = "/target/debug/libderive.so|2026-11-28|4096|Derive|Hash";
const DIRECTORY: &str = "/work/amenable";

fn found(next: Next) -> Option<ExpandResult<TopSubtree>> {
    let first = Db::default();
    let (env, arg) = (environment("1.0.0"), tokens(5));
    let sites = [span(1), span(2), span(3)];
    salsa::plumbing::extension::<ProcMacroExpansions, _>(&first).remember(
        &ProcMacroInput { identity: DYLIB, env: &env, cwd: DIRECTORY, arg: &arg, attr: None, sites },
        &expansion(),
    );
    // What the next run reads is what was written to the saved state.
    let bytes = rmp_serde::to_vec(&export_proc_macro_expansions(&first)).expect("the expansions are encoded");
    let saved: SavedExpansions = rmp_serde::from_slice(&bytes).expect("the expansions are decoded");
    let second = Db::default();
    import_proc_macro_expansions(&second, saved);

    let (identity, env, cwd, arg, sites) = match next {
        Next::NothingToSee => (DYLIB, environment("1.0.0"), DIRECTORY, tokens(5), sites),
        Next::SomethingToCatch(Catch::Dylib) => {
            ("/target/debug/libderive.so|2026-11-29|4096|Derive|Hash", environment("1.0.0"), DIRECTORY, tokens(5), sites)
        }
        Next::SomethingToCatch(Catch::Environment) => (DYLIB, environment("2.0.0"), DIRECTORY, tokens(5), sites),
        Next::SomethingToCatch(Catch::Directory) => (DYLIB, environment("1.0.0"), "/work/elsewhere", tokens(5), sites),
        Next::SomethingToCatch(Catch::Tokens) => (DYLIB, environment("1.0.0"), DIRECTORY, tokens(6), sites),
        Next::SomethingToCatch(Catch::Spans) => (DYLIB, environment("1.0.0"), DIRECTORY, tokens(5), [span(9), span(2), span(3)]),
    };
    salsa::plumbing::extension::<ProcMacroExpansions, _>(&second).find(&ProcMacroInput {
        identity,
        env: &env,
        cwd,
        arg: &arg,
        attr: None,
        sites,
    })
}

#[test]
fn an_expansion_of_an_earlier_run_is_found_for_the_input_it_was_made_for() {
    let taken = found(Next::NothingToSee).expect("the same input finds what an earlier run expanded");
    assert_eq!(taken, expansion());
}

#[test]
fn an_expansion_of_an_earlier_run_is_not_found_for_another_dylib_environment_directory_tokens_or_spans() {
    for catch in [Catch::Dylib, Catch::Environment, Catch::Directory, Catch::Tokens, Catch::Spans] {
        assert!(
            found(Next::SomethingToCatch(catch)).is_none(),
            "an expansion was taken for an input that differs ({})",
            match catch {
                Catch::Dylib => "dylib",
                Catch::Environment => "environment",
                Catch::Directory => "directory",
                Catch::Tokens => "tokens",
                Catch::Spans => "spans",
            }
        );
    }
}

#[test]
fn an_expansion_no_call_asked_for_is_not_kept_by_the_next_save() {
    let first = Db::default();
    let (env, arg) = (environment("1.0.0"), tokens(5));
    let input = ProcMacroInput {
        identity: DYLIB,
        env: &env,
        cwd: DIRECTORY,
        arg: &arg,
        attr: None,
        sites: [span(1), span(2), span(3)],
    };
    salsa::plumbing::extension::<ProcMacroExpansions, _>(&first).remember(&input, &expansion());
    assert_eq!(export_proc_macro_expansions(&first).len(), 1, "an expansion this run made is kept");

    let second = Db::default();
    import_proc_macro_expansions(&second, export_proc_macro_expansions(&first));
    assert_eq!(export_proc_macro_expansions(&second).len(), 0, "an expansion nothing asked for is dropped");
    assert!(salsa::plumbing::extension::<ProcMacroExpansions, _>(&second).find(&input).is_some());
    assert_eq!(export_proc_macro_expansions(&second).len(), 1, "an expansion that was asked for is kept");
}
