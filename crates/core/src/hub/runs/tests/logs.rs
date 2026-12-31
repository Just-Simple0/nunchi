//! What the hub logs, for tests that count it.

use std::fmt::{Debug, Write};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::DefaultGuard;
use tracing::{Event, Metadata, Subscriber};

/// The lines logged on this thread while it lives.
pub struct Logs {
    lines: Arc<Mutex<Vec<String>>>,
    logged: Arc<Notify>,
    _guard: DefaultGuard,
    // While only one subscriber exists, a thread without one can disable a log line
    // for every thread. Tests on other threads would then hide lines from this one.
    _second: tracing::Dispatch,
}

struct Collector(Arc<Mutex<Vec<String>>>, Arc<Notify>);
struct Line(String);

impl Logs {
    pub fn start() -> Self {
        let (lines, logged) = (Arc::default(), Arc::default());
        let collector = Collector(Arc::clone(&lines), Arc::clone(&logged));
        let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        Self {
            lines,
            logged,
            _guard: tracing::subscriber::set_default(collector),
            _second: second,
        }
    }

    /// Returns once a line with this text was logged.
    pub async fn wait_for(&self, text: &str) {
        while self.with(text).is_empty() {
            self.logged.notified().await;
        }
    }

    pub fn with(&self, text: &str) -> Vec<String> {
        let lines = self.lines.lock().unwrap();
        let fits = |line: &&String| line.contains(text);
        lines.iter().filter(fits).cloned().collect()
    }
}

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        write!(self.0, "{field}={value:?} ").unwrap();
    }
}

impl Subscriber for Collector {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        self.0.lock().unwrap().push(line.0);
        self.1.notify_one();
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}
