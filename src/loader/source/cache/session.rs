//! One load-and-probe run: the token its views share and the guard that scopes it.

use crate::loader::{Reporter, SemanticCargoOptions, SourceDatabase};
use crate::run_cache::RunCache;
use crate::sync::{Mutex, MutexGuard};
use crate::{CfgPlanning, CordialResult, CrateIr};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};

use tracing::instrument;
thread_local! {
    pub(super) static SESSION_TOKEN: RefCell<Option<Arc<CacheToken>>> = const { RefCell::new(None) };
}

/// How to load the real database when a run turns out to need it.
#[derive(Debug, Clone)]
struct LoadRecipe {
    root: PathBuf,
    options: SemanticCargoOptions,
}

/// The run's database: empty until something needs text, loaded only when
/// something needs the analysis itself.
#[derive(Debug, Default)]
struct Slot {
    database: Option<SourceDatabase>,
    loaded: bool,
}

/// Identity of one load-and-probe run, shared by every view created inside it.
/// It owns the run's single source database, created on first use because most
/// views never need one, and the cached results that let a run skip loading it.
pub(in crate::loader::source) struct CacheToken {
    // Whether the run projects more targets after the one it is on (see `SourceDatabase::more_targets_follow`).
    targets_follow: std::sync::atomic::AtomicBool,
    id: u64,
    slot: Mutex<Slot>,
    recipe: Mutex<Option<LoadRecipe>>,
    cache: Mutex<Option<Arc<RunCache>>>,
    reporter: Mutex<Reporter>,
}

impl std::fmt::Debug for CacheToken {
    #[tracing::instrument(level = "trace", skip(self, formatter))]
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("CacheToken").field(&self.id).finish()
    }
}

impl Default for CacheToken {
    #[tracing::instrument(level = "debug")]
    #[hotpath::measure]
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            targets_follow: Default::default(),
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            slot: crate::sync::mutex!(Slot::default(), "cache-token-slot"),
            recipe: crate::sync::mutex!(None, "cache-token-recipe"),
            cache: crate::sync::mutex!(None, "cache-token-cache"),
            reporter: crate::sync::mutex!(Reporter::default(), "cache-token-reporter"),
        }
    }
}

#[instrument(level = "debug", skip(mutex))]
#[hotpath::measure]
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CacheToken {
    /// Give this run the database that already holds its Cargo workspace.
    #[cfg(any(
        feature = "tracing",
        feature = "internal_error_chain",
        feature = "crate_attrs"
    ))]
    #[tracing::instrument(level = "trace", skip(self, database))]
    fn install(&self, database: SourceDatabase) {
        *locked(&self.slot) = Slot {
            database: Some(database),
            loaded: true,
        };
    }

    /// Run `f` against this run's database, creating a context-less one if the
    /// run has none yet. Enough for reading and parsing text; analysis needs
    /// [`Self::with_loaded_database`]. The lock is not reentrant: `f` must not
    /// request the database again.
    #[tracing::instrument(level = "trace", skip(self, f))]
    pub(super) fn with_database<R>(&self, f: impl FnOnce(&mut SourceDatabase) -> R) -> R {
        let mut slot = locked(&self.slot);
        f(slot.database.get_or_insert_with(SourceDatabase::new))
    }

    /// Run `f` against the database that holds the loaded Cargo workspace,
    /// loading it now if this run has deferred that until something needs it.
    #[tracing::instrument(level = "trace", skip(self, f), err(level = "warn"))]
    fn with_loaded_database<R>(
        &self,
        f: impl FnOnce(&mut SourceDatabase) -> CordialResult<R>,
    ) -> CordialResult<R> {
        let mut slot = locked(&self.slot);
        if !slot.loaded
            && let Some(recipe) = locked(&self.recipe).clone()
        {
            let reporter = locked(&self.reporter).clone();
            crate::host::loaded();
            crate::host::event("database: workspace loaded".to_owned());
            // The run cache's store also keeps the database a run leaves for the next.
            let saved = locked(&self.cache).as_ref().map(|cache| {
                let state = crate::loader::SavedState::at(cache.state_dir());
                // A project with no state of its own to use starts from the base: the sysroot, built
                // and saved once for every project in the store.
                if state.is_usable() {
                    return state;
                }
                match crate::ensure_base(&crate::SysrootCache::from_home(cache.home())) {
                    Some(base) => state.with_base(base),
                    None => state,
                }
            });
            let database = SourceDatabase::load_saved_reporting(
                &recipe.root,
                &recipe.options,
                &reporter,
                saved,
            )?;
            *slot = Slot {
                database: Some(database),
                loaded: true,
            };
        }
        f(slot.database.get_or_insert_with(SourceDatabase::new))
    }

    /// Say future long phases through `reporter`.
    #[tracing::instrument(level = "trace", skip(self, reporter))]
    fn set_reporter(&self, reporter: Reporter) {
        if let Some(database) = locked(&self.slot).database.as_mut() {
            database.set_reporter(reporter.clone());
        }
        *locked(&self.reporter) = reporter;
    }

    /// A target's IR: from the cached results when they hold it, otherwise
    /// projected from the database, which is then recorded for the next run.
    #[tracing::instrument(level = "debug", skip(self, target), err(level = "warn"))]
    #[hotpath::measure(impl_type = "CacheToken")]
    pub(super) fn project_target(
        &self,
        target: &crate::loader::CrateTarget,
    ) -> CordialResult<CrateIr> {
        let cache = locked(&self.cache).clone();
        let name = target.crate_name();
        if let Some(cache) = &cache {
            let read = std::time::Instant::now();
            match cache.read_crate_ir(name) {
                Ok(Some(ir)) => {
                    tracing::info!(
                        target: "cordial::cache",
                        crate_name = %name,
                        read_ms = u64::try_from(read.elapsed().as_millis()).unwrap_or(u64::MAX),
                        "result cache hit"
                    );
                    crate::host::cache_hit();
                    crate::host::event(format!("crate IR {name}: reused from the run cache"));
                    locked(&self.reporter).say(format!("Reusing the cached analysis of {name}"));
                    return Ok(ir);
                }
                Ok(None) => self.explain_miss(cache, name),
                Err(error) => {
                    crate::host::event(format!(
                        "crate IR {name}: cache unreadable; analysing again"
                    ));
                    tracing::warn!(target: "cordial::cache", error = ?error, "cached analysis unreadable; analysing again");
                }
            }
        }
        if cache.is_none() {
            crate::host::event(format!(
                "crate IR {name}: no cache key; analysing from scratch"
            ));
        }
        let follow = self.targets_follow.load(std::sync::atomic::Ordering::Relaxed);
        let ir = self.with_loaded_database(|database| {
            database.more_targets_follow(follow);
            database.project_target(target)
        })?;
        if let Some(cache) = &cache
            && let Err(error) = cache.write_crate_ir(name, &ir)
        {
            tracing::warn!(target: "cordial::cache", error = ?error, "could not record the analysis");
        }
        Ok(ir)
    }

    /// The workspace path-inclusion facts: cached when this run's results hold
    /// them, otherwise projected from the database and recorded.
    #[cfg(feature = "derives")]
    #[tracing::instrument(level = "debug", skip(self), err(level = "warn"))]
    #[hotpath::measure(impl_type = "CacheToken")]
    pub(super) fn path_inclusions(&self) -> CordialResult<crate::ir::PathInclusionFacts> {
        let cache = locked(&self.cache).clone();
        if let Some(cache) = &cache {
            match cache.read_path_inclusions() {
                Ok(Some(facts)) => {
                    crate::host::event("path inclusions: reused from the run cache".to_owned());
                    return Ok(facts);
                }
                Ok(None) => {
                    crate::host::event("path inclusions: not cached; projecting them".to_owned());
                }
                Err(error) => {
                    tracing::warn!(target: "cordial::cache", error = ?error, "cached path inclusions unreadable; analysing again");
                }
            }
        }
        let projecting = std::time::Instant::now();
        let facts = self.with_loaded_database(|database| database.project_path_inclusions())?;
        tracing::info!(
            target: "cordial::cache",
            elapsed_ms = u64::try_from(projecting.elapsed().as_millis()).unwrap_or(u64::MAX),
            "path inclusions: projected"
        );
        if let Some(cache) = &cache
            && let Err(error) = cache.write_path_inclusions(&facts)
        {
            tracing::warn!(target: "cordial::cache", error = ?error, "could not record the path inclusions");
        }
        Ok(facts)
    }

    /// The workspace call-graph facts under `policy`: cached when this run's
    /// results hold them, otherwise computed by `compute` and recorded.
    #[cfg(feature = "tracing")]
    #[tracing::instrument(level = "debug", skip(self, compute), err(level = "warn"))]
    #[hotpath::measure(impl_type = "CacheToken")]
    pub(super) fn call_graph(
        &self,
        policy: &str,
        compute: impl FnOnce() -> CordialResult<crate::etiquettes::tracing::CallGraphFacts>,
    ) -> CordialResult<crate::etiquettes::tracing::CallGraphFacts> {
        let cache = locked(&self.cache).clone();
        if let Some(cache) = &cache {
            match cache.read_call_graph(policy) {
                Ok(Some(facts)) => {
                    crate::host::cache_hit();
                    crate::host::event("call graph: reused from the run cache".to_owned());
                    return Ok(facts);
                }
                Ok(None) => {
                    crate::host::event("call graph: not cached; building it".to_owned());
                }
                Err(error) => {
                    crate::host::event("call graph: cache unreadable; building it".to_owned());
                    tracing::warn!(target: "cordial::cache", error = ?error, "cached call graph unreadable; building it");
                }
            }
        } else {
            crate::host::event("call graph: no cache key; building it".to_owned());
        }
        let building = std::time::Instant::now();
        let facts = compute()?;
        tracing::info!(
            target: "cordial::cache",
            elapsed_ms = u64::try_from(building.elapsed().as_millis()).unwrap_or(u64::MAX),
            "call graph: built"
        );
        if let Some(cache) = &cache
            && let Err(error) = cache.write_call_graph(policy, &facts)
        {
            tracing::warn!(target: "cordial::cache", error = ?error, "could not record the call graph");
        }
        Ok(facts)
    }

    /// Say why the cached results do not apply, naming the inputs that changed.
    #[tracing::instrument(level = "debug", skip(self, cache))]
    #[hotpath::measure]
    fn explain_miss(&self, cache: &RunCache, crate_name: &str) {
        let changed = cache.changed_since_last(crate_name);
        let shown: Vec<_> = changed.iter().take(3).cloned().collect();
        tracing::info!(
            target: "cordial::cache",
            crate_name,
            changed = changed.len(),
            first = ?shown,
            "result cache miss"
        );
        let reason = if changed.is_empty() {
            "no earlier analysis".to_string()
        } else {
            format!(
                "{} input(s) changed, e.g. {}",
                changed.len(),
                shown.join(", ")
            )
        };
        crate::host::event(format!(
            "crate IR {crate_name}: not cached ({reason}); analysing"
        ));
        locked(&self.reporter).say(format!("Analysing {crate_name} ({reason})"));
    }
}

/// Retain parsed files across all crate views in one load-and-probe run.
pub(crate) struct ParsedSourceSession {
    previous: Option<Arc<CacheToken>>,
    token: Arc<CacheToken>,
}

impl ParsedSourceSession {
    #[tracing::instrument(level = "debug")]
    #[hotpath::measure]
    pub(crate) fn begin() -> Self {
        let token = Arc::new(CacheToken::default());
        let previous = SESSION_TOKEN.with(|current| current.replace(Some(token.clone())));
        Self { previous, token }
    }

    /// Begin a run whose database holds the Cargo workspace at `root`, loaded
    /// now. A root that is not a loadable crate or workspace is an error.
    #[cfg(any(
        feature = "tracing",
        feature = "internal_error_chain",
        feature = "crate_attrs"
    ))]
    #[tracing::instrument(level = "debug", err(level = "warn"), skip(reporter, planning))]
    #[hotpath::measure]
    pub(crate) fn begin_in(
        root: &std::path::Path,
        reporter: &Reporter,
        planning: CfgPlanning,
    ) -> CordialResult<Self> {
        let database = SourceDatabase::load_reporting(
            root,
            &SemanticCargoOptions::default().with_cfg_planning(planning),
            reporter,
        )?;
        let session = Self::begin();
        session.token.install(database);
        Ok(session)
    }

    /// Begin a run that loads the workspace only if its results are not already
    /// cached. `cache` is `None` when the inputs could not be gathered, in which
    /// case the workspace loads on first use and nothing is reused.
    #[tracing::instrument(level = "debug", skip(cache, planning, reuse_across_edits))]
    #[hotpath::measure]
    pub(crate) fn begin_deferred(
        root: &std::path::Path,
        planning: CfgPlanning,
        reuse_across_edits: bool,
        cache: Option<RunCache>,
    ) -> Self {
        let session = Self::begin();
        *locked(&session.token.recipe) = Some(LoadRecipe {
            root: root.to_path_buf(),
            options: SemanticCargoOptions::default()
                .with_cfg_planning(planning)
                .with_reuse_across_edits(reuse_across_edits),
        });
        *locked(&session.token.cache) = cache.map(Arc::new);
        session
    }

    /// Say whether more targets are projected after the next (see `SourceDatabase::more_targets_follow`).
    #[tracing::instrument(level = "trace", skip(self))]
    pub(crate) fn more_targets_follow(&self, follow: bool) {
        self.token.targets_follow.store(follow, std::sync::atomic::Ordering::Relaxed);
    }

    /// Say the database's long phases and cache decisions through `reporter`.
    #[tracing::instrument(level = "trace", skip(self, reporter))]
    pub(crate) fn set_reporter(&self, reporter: Reporter) {
        self.token.set_reporter(reporter);
    }

    /// The evidence error-field apply plans from for `target`, read through the
    /// run database's queries.
    #[cfg(feature = "internal_error_chain")]
    #[tracing::instrument(level = "debug", skip(self, target), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn apply_evidence(
        &self,
        target: &crate::loader::CrateTarget,
        strategy: crate::config::ErrorFieldStrategy,
    ) -> CordialResult<crate::etiquettes::internal_error_chain::ApplyEvidence> {
        self.token
            .with_loaded_database(|database| database.apply_evidence(target.crate_root(), strategy))
    }

    /// Project one target's source and semantic evidence: from the cached
    /// results when they hold it, otherwise from the run database.
    #[tracing::instrument(level = "debug", skip(self, target), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn project_target(
        &self,
        target: &crate::loader::CrateTarget,
    ) -> CordialResult<CrateIr> {
        self.token.project_target(target)
    }
}

impl Drop for ParsedSourceSession {
    #[tracing::instrument(level = "trace", skip(self))]
    fn drop(&mut self) {
        SESSION_TOKEN.with(|current| {
            current.replace(self.previous.take());
        });
    }
}
