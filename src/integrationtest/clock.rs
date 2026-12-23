//! When things happened in the conversation with a server: what the
//! benchmark's latencies and startup times are computed from
//! ([`super::benchmark::record`]).
//!
//! Every time is taken at the pipe. A message's arrival is stamped by the
//! task that reads its frame, not when the harness gets to it, so a wait
//! of the harness (the quiet after a push or after a ready message) is in
//! no time. The cases do not read any of this.

use std::collections::HashMap;

use serde_json::Value;
use tokio::time::Instant;

/// A message from the server and when its last byte was read.
pub(super) struct Arrived {
    pub(super) message: Value,
    pub(super) at: Instant,
}

/// One request and its answer.
#[derive(Clone, Copy)]
pub(super) struct Exchange {
    /// Just before the request is written to the pipe.
    pub(super) sent: Instant,
    /// `None` when no answer came before the harness stopped waiting.
    pub(super) answered: Option<Instant>,
    /// The answer is an error.
    pub(super) refused: bool,
}

pub(super) struct Clock {
    /// Just before the server process is started.
    pub(super) started: Instant,
    /// The arrival of the ready message the harness went by.
    pub(super) ready: Option<Instant>,
    /// The arrival of the last message before the quiet that confirmed the
    /// ready message: a server can say it is ready and still be building.
    pub(super) settled: Option<Instant>,
    /// Just before the last `didOpen`, `didChange` or `didClose` is written.
    pub(super) document_sent: Option<Instant>,
    /// The arrival of the last diagnostics pushed for a URI, forgotten
    /// with the diagnostics themselves.
    pub(super) pushed: HashMap<String, Instant>,
    exchanges: Vec<Exchange>,
}

impl Clock {
    pub(super) fn start() -> Self {
        Self {
            started: Instant::now(),
            ready: None,
            settled: None,
            document_sent: None,
            pushed: HashMap::new(),
            exchanges: Vec::new(),
        }
    }

    pub(super) fn exchanged(&mut self, exchange: Exchange) {
        self.exchanges.push(exchange);
    }

    /// The requests asked since this was last called, in order.
    pub(super) fn take_exchanges(&mut self) -> Vec<Exchange> {
        std::mem::take(&mut self.exchanges)
    }
}

/// From `from` to `until`, in milliseconds with their fraction. `None`
/// when `until` is before `from`: that did not answer what happened at
/// `from`, and 0 ms would be a false time.
pub(super) fn millis_between(from: Instant, until: Instant) -> Option<f64> {
    let took = until.checked_duration_since(from)?;
    Some(took.as_secs_f64() * 1000.0)
}
