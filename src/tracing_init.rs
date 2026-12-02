//! Install the process tracing subscriber.

use tracing_subscriber::EnvFilter;

mod profile;
pub use profile::{TestProfileGuard, profile_test};

/// The variable that makes the log show each span when it ends, with the time it took.
pub const LOG_SPANS_VARIABLE: &str = "CORDIAL_LOG_SPANS";

/// Which span events the log shows for a setting of [`LOG_SPANS_VARIABLE`]: `close` shows each
/// span as it ends with `time.busy` (the time it ran) and `time.idle`, `all` shows it entering and
/// leaving too, and anything else shows none. Which spans exist is still `RUST_LOG`'s to say, so a
/// run can ask for the timings of one module at `debug` and not drown in the rest.
#[tracing::instrument(level = "trace")]
pub fn span_events(setting: Option<&str>) -> tracing_subscriber::fmt::format::FmtSpan {
    use tracing_subscriber::fmt::format::FmtSpan;
    match setting {
        Some("close") => FmtSpan::CLOSE,
        Some("all") => FmtSpan::FULL,
        _ => FmtSpan::NONE,
    }
}

/// Say, in the log, what every panic was doing: its message, where it was, the thread, the queries that were
/// running (with their keys) when it struck. A panic of a query has the stack of the thread that ran it, which is
/// gone once the panic unwinds, and a panic does not strike in the same place twice. Installed once, ahead of the
/// hook that was there, which still runs.
#[tracing::instrument(level = "debug")]
pub fn install_panic_event() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let message = info
                .payload()
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| info.payload().downcast_ref::<&str>().copied())
                .unwrap_or("(a panic with no message)");
            let location = info.location().map_or_else(String::new, ToString::to_string);
            // The first few say the call stack too, which the queries do not when the panic is not in one (a thread that verifies the state before it is saved): every one of them
            // is the same one over again, and a stack is long.
            static SAID_FROM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID_FROM.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 2 {
                tracing::error!(target: "cordial::panic", %location, from = %std::backtrace::Backtrace::force_capture(), "where a panic was");
            }
            tracing::error!(
                target: "cordial::panic",
                thread = std::thread::current().name().unwrap_or("(unnamed)"),
                %location,
                queries = %salsa::Backtrace::capture().map(|stack| stack.to_string()).unwrap_or_default(),
                message = %message.chars().take(400).collect::<String>(),
                "a panic"
            );
            previous(info);
        }));
    });
}

/// Cordial's own events at `info`; dependencies only at `warn`.
const TEST_DEFAULT_FILTER: &str = "warn,cordial=info";

/// Read `RUST_LOG` and install a fmt subscriber.
///
/// The default shows cordial's own events at `info` and dependencies at `warn`
/// (`warn,cordial=info`). Dependencies such as `salsa` log `info` for every
/// query execution, which drowns out cordial's events without telling a test
/// author anything. Nothing is silenced: dependency warnings and errors still
/// appear, and `RUST_LOG=salsa=info` (or similar) brings their detail back.
///
/// Safe to call more than once (`try_init` ignores an already-set subscriber).
/// `main` and each `#[test]` under `tests/` should call this.
#[tracing::instrument(level = "debug")]
#[hotpath::measure]
pub fn init_tracing() {
    install_panic_event();
    profile::start();
    init_tracing_with_default(TEST_DEFAULT_FILTER);
}

/// Install the process tracing subscriber for the CLI.
///
/// The CLI uses progress indicators for routine responsiveness, so tracing
/// defaults to warnings unless `RUST_LOG` asks for more detail.
#[tracing::instrument(level = "debug")]
#[hotpath::measure]
pub fn init_cli_tracing() {
    install_panic_event();
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    // The install site reads `RUST_LOG` itself; the subscriber policy checks
    // for `try_from_default_env` + `unwrap_or*` in the function that installs.
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    // The live status counts Salsa's query executions whatever `RUST_LOG` says, so its
    // layer has a filter of its own and the log's filter applies to the log alone.
    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(crate::host::stderr)
                .with_span_events(span_events(
                    std::env::var(LOG_SPANS_VARIABLE).ok().as_deref(),
                ))
                .with_filter(filter),
        )
        .with(crate::LiveLayer.with_filter(crate::live_filter()))
        .with(crate::MetricsLayer.with_filter(crate::metrics_filter()))
        .try_init();
    // The run's clock starts here.
    let _ = crate::LiveStatus::global();
}

/// A `fmt` layer for tests that install their own thread-local subscriber.
///
/// A test that attaches a recorder layer with `tracing::subscriber::set_default`
/// replaces the global subscriber from [`init_tracing`], so its output would
/// vanish. Adding this layer keeps the same output and `RUST_LOG` handling.
/// The filter applies to this layer alone, so recorder layers still see every
/// event and span they assert on.
#[tracing::instrument(level = "debug")]
#[hotpath::measure]
pub fn tracing_fmt_layer<S>() -> impl tracing_subscriber::Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    use tracing_subscriber::Layer;
    tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(env_filter(TEST_DEFAULT_FILTER))
}

#[tracing::instrument(level = "debug")]
#[hotpath::measure]
fn env_filter(default_filter: &str) -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter))
}

#[tracing::instrument(level = "debug")]
#[hotpath::measure]
fn init_tracing_with_default(default_filter: &str) {
    // The install site reads `RUST_LOG` itself; the subscriber policy checks
    // for `try_from_default_env` + `unwrap_or*` in the function that installs.
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
    // Through `host::stderr`, as every command's output is. The run's metrics are counted beside the log, each layer under a filter of
    // its own (the live status counts the queries Salsa executed, as it does in a run of the command), so that a test reads what its run did as numbers and has the log of it too: a test that installs a subscriber of its own
    // for the metrics replaces this one, and the log of what it ran is gone.
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(crate::host::stderr)
                .with_filter(filter),
        )
        .with(crate::LiveLayer.with_filter(crate::live_filter()))
        .with(crate::MetricsLayer.with_filter(crate::metrics_filter()))
        .try_init();
}
