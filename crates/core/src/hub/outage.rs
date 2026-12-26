//! Something that is tried over and over and fails.

use std::time::Duration;

use tokio::time::Instant;

use crate::Error;

/// Between two log lines about the same outage.
const REPEAT: Duration = Duration::from_secs(60);

/// Logs an outage when it begins, now and then while it lasts, and when it is over.
pub(super) struct Outage {
    what: &'static str,
    tries: u64,
    logged: Option<Instant>,
}

impl Outage {
    /// `what` is what does not work.
    pub(super) fn of(what: &'static str) -> Self {
        Self {
            what,
            tries: 0,
            logged: None,
        }
    }

    pub(super) fn failed(&mut self, err: &Error) {
        self.tries += 1;
        if self.logged.is_none_or(|at| at.elapsed() >= REPEAT) {
            self.logged = Some(Instant::now());
            tracing::error!(what = self.what, failed_tries = self.tries, %err, "failed; trying again");
        }
    }

    pub(super) fn worked(&mut self) {
        if self.logged.take().is_some() {
            tracing::warn!(what = self.what, failed_tries = self.tries, "works again");
        }
        self.tries = 0;
    }
}
