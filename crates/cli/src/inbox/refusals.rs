use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;

const INTERVAL: Duration = Duration::from_secs(60);

type Counts = Mutex<BTreeMap<(String, u16), u64>>;

/// Counts requests that did not authenticate, so that a public flood cannot fill the log.
/// The counts are logged a minute after the first one, and when this is dropped.
#[derive(Default)]
pub(super) struct Refusals(Arc<Counts>);

impl Refusals {
    /// `path` must be a route pattern: a path the client chose could be secret or unbounded.
    pub fn count(&self, path: &str, status: StatusCode) {
        let mut counts = self.0.lock().unwrap_or_else(|err| err.into_inner());
        if counts.is_empty() {
            let counts = self.0.clone();
            tokio::spawn(async move {
                tokio::time::sleep(INTERVAL).await;
                log(&counts);
            });
        }
        *counts
            .entry((path.to_owned(), status.as_u16()))
            .or_default() += 1;
    }
}

impl Drop for Refusals {
    fn drop(&mut self) {
        log(&self.0);
    }
}

fn log(counts: &Counts) {
    let counts = std::mem::take(&mut *counts.lock().unwrap_or_else(|err| err.into_inner()));
    for ((path, status), count) in counts {
        tracing::info!(path, status, count, "inbox requests refused");
    }
}
