#![cfg(feature = "tracing")]

//! Failed reads release their flip session before the database is reused.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cordial::{
    CfgPlanning, CrateTarget, IrView, SemanticCargoOptions, SemanticContextKey,
    SemanticReturnContract, SemanticType, SourceDatabase,
};
use miette::{IntoDiagnostic, Result};
use tracing_subscriber::layer::SubscriberExt;

const LIBRARY: &str = "\
#[cfg(not(test))]
pub fn selected() -> u32 { 1 }
#[cfg(test)]
pub fn selected() -> u64 { 2 }
#[cfg(kani)]
pub fn gated() { let _ = selected(); }
";

#[derive(Clone, Copy)]
enum CancelAt {
    /// Inside the branded read: returned as an error from `read_leaves`.
    Evidence,
    /// After the branded read: unwinds directly to the outer flip session.
    AfterRead,
    /// Follow-up gate discovery after the leaf evidence has been read.
    LeafPlanning,
    /// Optional context evidence: publishes an incomplete plan, not a variant.
    ContextEvidence,
    /// After every harvested call has resolved, before the batch can publish.
    ContextHarvest,
    /// Follow-up discovery after harvesting and observability have succeeded.
    ContextPlanning,
}

#[derive(Clone)]
struct CancelRead {
    at: CancelAt,
    fired: Arc<AtomicBool>,
    harvested: Arc<AtomicBool>,
    worker_cancelled: Arc<AtomicBool>,
}

impl<S> tracing_subscriber::Layer<S> for CancelRead
where
    S: tracing::Subscriber + for<'lookup> tracing_subscriber::registry::LookupSpan<'lookup>,
{
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Fields {
            function: String,
            query: String,
            message: String,
        }

        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.record_str(field, &format!("{value:?}"));
            }

            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                match field.name() {
                    "function" => self.function = value.trim_matches('"').to_owned(),
                    "query" => self.query = value.trim_matches('"').to_owned(),
                    "message" => self.message = value.to_owned(),
                    _ => {}
                }
            }
        }

        let mut fields = Fields::default();
        event.record(&mut fields);
        if event.metadata().target() == "cordial::semantic::contexts"
            && fields.message == "the calls a flipped context's functions make were resolved"
        {
            self.harvested.store(true, Ordering::SeqCst);
        }
        let cancel = match self.at {
            CancelAt::Evidence => {
                event.metadata().target() == "cordial::semantic::queries"
                    && fields.query == "direct"
                    && fields.function == "leaf_probe"
            }
            CancelAt::AfterRead => {
                event.metadata().target() == "cordial::semantic::leaves"
                    && fields.message == "leaf context read"
            }
            CancelAt::LeafPlanning | CancelAt::ContextPlanning => false,
            CancelAt::ContextHarvest => self.harvested.load(Ordering::SeqCst),
            CancelAt::ContextEvidence => {
                event.metadata().target() == "cordial::semantic::queries"
                    && fields.query == "direct"
                    && fields.function == "gated"
            }
        };
        if cancel && !self.fired.swap(true, Ordering::SeqCst) {
            self.worker_cancelled.store(
                std::thread::current().name() == Some("cordial-prime"),
                Ordering::SeqCst,
            );
            std::panic::resume_unwind(Box::new(salsa::Cancelled::Local));
        }
    }

    fn on_enter(&self, id: &tracing::Id, ctx: tracing_subscriber::layer::Context<'_, S>) {
        if (matches!(self.at, CancelAt::LeafPlanning)
            || matches!(self.at, CancelAt::ContextPlanning)
                && self.harvested.load(Ordering::SeqCst))
            && ctx
                .metadata(id)
                .is_some_and(|metadata| metadata.name() == "asked")
            && !self.fired.swap(true, Ordering::SeqCst)
        {
            std::panic::resume_unwind(Box::new(salsa::Cancelled::Local));
        }
    }
}

fn specimen() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir().into_diagnostic()?;
    std::fs::create_dir(root.path().join("src")).into_diagnostic()?;
    std::fs::create_dir(root.path().join("tests")).into_diagnostic()?;
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname='flip_errors'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .into_diagnostic()?;
    std::fs::write(root.path().join("src/lib.rs"), LIBRARY).into_diagnostic()?;
    std::fs::write(
        root.path().join("tests/probe.rs"),
        "#[test]\nfn leaf_probe() { let _ = flip_errors::selected(); }\n",
    )
    .into_diagnostic()?;
    Ok(root)
}

fn cancellation_restores(at: CancelAt) -> Result<()> {
    let root = specimen()?;
    let path = root.path().join("src/lib.rs");
    let options = SemanticCargoOptions::default()
        .with_cfg_contexts(vec![SemanticContextKey::enabling(["kani"])])
        .with_cfg_planning(if matches!(at, CancelAt::ContextPlanning) {
            CfgPlanning::Automatic
        } else {
            CfgPlanning::Explicit
        });
    let mut db = SourceDatabase::load_with(root.path(), &options).into_diagnostic()?;
    let target = CrateTarget::new("flip_errors", root.path());
    let fired = Arc::new(AtomicBool::new(false));
    let worker_cancelled = Arc::new(AtomicBool::new(false));
    let subscriber = tracing_subscriber::registry().with(CancelRead {
        at,
        fired: fired.clone(),
        harvested: Arc::new(AtomicBool::new(false)),
        worker_cancelled: worker_cancelled.clone(),
    });
    let projected = tracing::subscriber::with_default(subscriber, || db.project_target(&target));
    assert!(
        fired.load(Ordering::SeqCst),
        "the requested boundary was reached"
    );
    if matches!(at, CancelAt::Evidence) {
        assert!(
            worker_cancelled.load(Ordering::SeqCst),
            "leaf priming must return its worker's native cancellation"
        );
    }
    if matches!(
        at,
        CancelAt::ContextEvidence | CancelAt::ContextHarvest | CancelAt::ContextPlanning
    ) {
        let graph = projected.into_diagnostic()?;
        let plan = graph.semantic_context_plan().into_diagnostic()?;
        assert!(plan.is_some_and(|plan| !*plan.complete()));
        let kani = SemanticContextKey::enabling(["kani"]);
        let gated = graph
            .nodes_matching(&cordial::BasicQuery::items())
            .into_iter()
            .find(|node| node.weight().name().as_deref() == Some("gated"))
            .ok_or_else(|| miette::miette!("the gated source item must still have a node"))?;
        let node = gated.id();
        assert_eq!(
            graph.active_contexts(node).into_diagnostic()?,
            Some(vec![]),
            "an incomplete context must not mark harvested functions active"
        );
        assert!(
            graph
                .semantic_context_functions(node)
                .into_diagnostic()?
                .is_empty(),
            "an incomplete context must not publish harvested facts"
        );
        assert!(
            graph.context_children(node, &kani).is_empty(),
            "an incomplete context must not publish harvested call edges"
        );
    } else {
        let error = projected.expect_err("the leaf pass must report cancellation");
        assert!(matches!(
            error
                .source()
                .and_then(|source| source.downcast_ref::<salsa::Cancelled>()),
            Some(salsa::Cancelled::Local)
        ));
    }

    // Both test and kani cfgs must be gone before a new read of this database.
    let outputs = db
        .read_context(|read| {
            let mut outputs = Vec::new();
            for function in read.functions(&path)? {
                if let Some(facts) = function.evidence()? {
                    outputs.push((facts.label().to_owned(), facts.output().clone()));
                }
            }
            Ok(outputs)
        })
        .into_diagnostic()?;
    assert_eq!(
        outputs,
        vec![(
            "selected".to_owned(),
            SemanticReturnContract::Other(SemanticType::Scalar("u32".to_owned()))
        )]
    );

    // A fresh full projection must be able to start and finish another layer.
    let graph = db.project_target(&target).into_diagnostic()?;
    let leaves = graph.leaf_functions().into_diagnostic()?;
    assert_eq!(leaves.len(), 1);
    assert_eq!(leaves[0].callees().len(), 1);
    assert_eq!(leaves[0].callees()[0].path(), "flip_errors::selected");
    Ok(())
}

#[test]
fn returned_leaf_error_restores_the_shared_session() -> Result<()> {
    cancellation_restores(CancelAt::Evidence)
}

#[test]
fn native_cancellation_after_a_read_restores_the_shared_session() -> Result<()> {
    cancellation_restores(CancelAt::AfterRead)
}

#[test]
fn cancellation_during_leaf_planning_restores_without_retaining_the_context() -> Result<()> {
    cancellation_restores(CancelAt::LeafPlanning)
}

#[test]
fn an_incomplete_context_does_not_retain_its_cancelled_variant() -> Result<()> {
    cancellation_restores(CancelAt::ContextEvidence)
}

#[test]
fn cancellation_after_context_harvesting_discards_its_owned_batch() -> Result<()> {
    cancellation_restores(CancelAt::ContextHarvest)
}

#[test]
fn cancellation_during_context_planning_discards_the_harvested_batch() -> Result<()> {
    cancellation_restores(CancelAt::ContextPlanning)
}
