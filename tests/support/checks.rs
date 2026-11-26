//! The checks of a batched test: one run, and many things said of it.
//!
//! Each check says what it looked at and whether it held, in the log, where the library's own events are, so that a
//! failure is read there with the run's events around it. The test fails once, at the end, naming every check that did
//! not hold, and not at the first.

use miette::{Result, miette};

/// What a batched test has checked so far.
#[derive(Default)]
pub struct Checks {
    failed: Vec<String>,
}

impl Checks {
    /// Say whether `name` held. `detail` is what to read when it did not, and is made only then.
    pub fn check(&mut self, name: &str, held: bool, detail: impl FnOnce() -> String) {
        if held {
            tracing::info!(target: "cordial::checks", check = name, "held");
        } else {
            tracing::error!(target: "cordial::checks", check = name, detail = %detail(), "did not hold");
            self.failed.push(name.to_owned());
        }
    }

    /// Fail with every check that did not hold.
    pub fn finish(self) -> Result<()> {
        if self.failed.is_empty() {
            Ok(())
        } else {
            Err(miette!("{} checks did not hold, said in the log as `cordial::checks`: {:#?}", self.failed.len(), self.failed))
        }
    }
}
