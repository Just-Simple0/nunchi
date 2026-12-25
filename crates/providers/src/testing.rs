//! Time in tests that talk to a loopback server.

use std::pin::pin;
use std::task::{Context, Waker};
use std::time::Duration;

/// Moves the clock ahead by `by` at once and lets it run on. A fake server calls this while a
/// client waits for its answer, so what the client had done by then never depends on how fast
/// the machine is. It does not yield, so a cancelled server cannot leave the clock stopped.
pub(crate) fn leap(by: Duration) {
    tokio::time::pause();
    // The first poll moves the clock; the rest would only yield.
    let _ = pin!(tokio::time::advance(by)).poll(&mut Context::from_waker(Waker::noop()));
    tokio::time::resume();
}
