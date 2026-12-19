//! Reusable workers for scoped passes over independent items.
//!
//! Rayon joins every worker before the round returns, so items, callbacks and
//! resources can borrow the caller's state. Each worker owns its resource for
//! the round. A permit bounds each item, allowing the pressure ladder to narrow
//! or widen concurrency while a round runs. Unwinding releases that permit;
//! worker panics propagate only after every started worker has joined.
//!
//! The Tokio runtime remains the process driver for asynchronous child jobs.
//! Query work uses a separate fixed pool, without per-round thread creation or
//! per-item asynchronous tasks.

use std::any::Any;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use tokio::runtime::{Builder, Runtime};
use tracing::instrument;

/// Stack for a worker: inferring a body recurses deeply, and a spawned thread's default stack is far
/// smaller than the main thread's.
const STACK_BYTES: usize = 64 * 1024 * 1024;

/// How long an idle thread of the pool is kept: the run, for all there is to it.
const KEEP_IDLE: Duration = Duration::from_secs(60 * 60);

/// How many items run at once at most: the cores there are.
#[must_use]
pub fn pool_size() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();

#[hotpath::measure]
pub(crate) fn runtime() -> Option<&'static Runtime> {
    RUNTIME
        .get_or_init(|| {
            let built = Builder::new_multi_thread()
                .enable_io()
                .worker_threads(1)
                .max_blocking_threads(pool_size())
                .thread_name("cordial-prime")
                .thread_stack_size(STACK_BYTES)
                .thread_keep_alive(KEEP_IDLE)
                .build();
            match built {
                Ok(runtime) => Some(runtime),
                Err(error) => {
                    tracing::warn!(error = ?error, "could not start the worker runtime");
                    None
                }
            }
        })
        .as_ref()
}

/// The reusable query pool. Failure to create it leaves a serial fallback.
fn pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        match rayon::ThreadPoolBuilder::new()
            .num_threads(pool_size())
            .thread_name(|_| "cordial-prime".to_owned())
            .stack_size(STACK_BYTES)
            .build()
        {
            Ok(pool) => Some(pool),
            Err(error) => {
                tracing::warn!(error = ?error, "could not start the query pool");
                None
            }
        }
    })
    .as_ref()
}

/// Admission is separate from worker ownership, so pressure changes affect the
/// next item even when every resource already belongs to a running worker.
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

struct GateState {
    allowed: usize,
    running: usize,
}

fn gate() -> &'static Gate {
    static GATE: OnceLock<Gate> = OnceLock::new();
    GATE.get_or_init(|| Gate {
        state: Mutex::new(GateState {
            allowed: pool_size(),
            running: 0,
        }),
        changed: Condvar::new(),
    })
}

/// Owns one admission until the item finishes, including during unwinding.
struct Permit(&'static Gate);

impl Gate {
    fn acquire(&'static self) -> Permit {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while state.running >= state.allowed {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.running += 1;
        Permit(self)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.running -= 1;
        self.0.changed.notify_all();
    }
}

/// Allow `workers` items to run at once (at least one, at most [`pool_size`]).
/// Already running items finish before a narrower limit admits new work.
#[instrument(level = "debug")]
#[hotpath::measure]
pub fn allow(workers: usize) {
    let gate = gate();
    let mut state = gate.state.lock().unwrap_or_else(PoisonError::into_inner);
    state.allowed = workers.clamp(1, pool_size());
    gate.changed.notify_all();
}

/// How many items may run at once now.
#[must_use]
pub fn allowed() -> usize {
    gate()
        .state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .allowed
}

/// The items and callbacks are borrowed by workers until the scope joins them.
struct Round<'a, T, W, S> {
    items: &'a [T],
    next: AtomicUsize,
    work: W,
    stop: S,
    panicked: AtomicBool,
    first_panic: Mutex<Option<Box<dyn Any + Send>>>,
}

impl<T, W, S> Round<'_, T, W, S> {
    /// Claim an ordered prefix, checking pressure again after a competing claim.
    fn claim(&self) -> Option<usize>
    where
        S: Fn(usize) -> bool,
    {
        loop {
            let now = self.next.load(Ordering::SeqCst);
            if self.panicked.load(Ordering::SeqCst) || now >= self.items.len() || (self.stop)(now) {
                return None;
            }
            if self
                .next
                .compare_exchange(now, now + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Some(now);
            }
        }
    }

    /// A resource has one owner for the round; no shared resource registry or
    /// resource-availability check is needed after an item has been claimed.
    fn worker<R>(&self, resource: R, dispatch: &tracing::Dispatch)
    where
        W: Fn(&R, &T),
        S: Fn(usize) -> bool,
    {
        loop {
            let permit = gate().acquire();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tracing::dispatcher::with_default(dispatch, || {
                    let index = self.claim()?;
                    (self.work)(&resource, &self.items[index]);
                    Some(())
                })
            }));
            drop(permit);
            match outcome {
                Ok(Some(())) => {}
                Ok(None) => break,
                Err(payload) => {
                    self.panicked.store(true, Ordering::SeqCst);
                    self.first_panic
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get_or_insert(payload);
                    break;
                }
            }
        }
    }
}

/// Run `work` on an ordered prefix of `items[range]`, then join every worker.
/// Each worker owns one resource, and at most [`allowed`] items run at once.
/// `stop` is asked how many items have been claimed before another is claimed.
/// Returns that prefix's length. Items and callbacks may borrow caller state.
///
/// Without a query pool, the same admission and stop rules apply serially.
/// An empty resource list performs no work.
///
/// # Panics
///
/// Resumes the first worker panic after all workers join and release their
/// resources. An invalid range panics before starting any worker.
#[instrument(level = "debug", skip_all, fields(items = range.len()))]
#[hotpath::measure]
pub fn run_items<T, R, W, S>(
    items: &[T],
    range: Range<usize>,
    resources: Vec<R>,
    work: W,
    stop: S,
) -> usize
where
    T: Sync,
    R: Send,
    W: Fn(&R, &T) + Sync,
    S: Fn(usize) -> bool + Sync,
{
    let round = Round {
        items: &items[range],
        next: AtomicUsize::new(0),
        work,
        stop,
        panicked: AtomicBool::new(false),
        first_panic: Mutex::new(None),
    };
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    if let Some(pool) = pool() {
        pool.scope(|scope| {
            for resource in resources {
                let (round, dispatch) = (&round, &dispatch);
                scope.spawn(move |_| round.worker(resource, dispatch));
            }
        });
    } else {
        for resource in resources {
            round.worker(resource, &dispatch);
        }
    }
    let first = round
        .first_panic
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(payload) = first {
        std::panic::resume_unwind(payload);
    }
    round.next.load(Ordering::SeqCst)
}
