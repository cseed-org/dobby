//! A server of the club's own may sleep while nobody asks. On Modal, a Web Function keeps a question
//! until it is awake. A Server or an Endpoint has no queue: it answers 503 until it has started
//! (<https://modal.com/docs/guide/servers.md>), so Dobby has to ask again.

use crate::http::Reply;
use dobby_core::Result;
use reqwest::StatusCode;
use std::{
    sync::{Mutex, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// When nobody heard a 503 for this long, the next one is the start of another sleep. Longer than the
/// minute between two runs of the summaries.
const FORGOTTEN: Duration = Duration::from_secs(2 * 60);

/// Remembers since when the server is waking up, for all questions together.
pub struct Waking {
    again: Duration,
    limit: Duration,
    seen: Mutex<Option<Seen>>,
}

#[derive(Clone, Copy)]
struct Seen {
    first: Instant,
    last: Instant,
}

impl Waking {
    pub const AGAIN: Duration = Duration::from_secs(5);

    /// Asks every `again`, until the server has had `limit` to wake up.
    pub const fn new(again: Duration, limit: Duration) -> Self {
        Self { again, limit, seen: Mutex::new(None) }
    }

    /// Sends it until the answer is something else than a 503, or the time is over. `send` gets how
    /// long it may still take. A 503 did nothing, but one about a result is an answer like any other.
    pub async fn ask<F>(&self, send: impl Fn(Duration) -> F) -> Result<Reply>
    where
        F: Future<Output = Result<Reply>>,
    {
        let started = Instant::now();
        loop {
            let reply = send(self.limit.saturating_sub(started.elapsed())).await;
            let is_asleep = reply.as_ref().is_ok_and(|reply| {
                reply.status == StatusCode::SERVICE_UNAVAILABLE && !reply.accepted
            });
            self.note(is_asleep);
            if !is_asleep || !self.goes_on() {
                return reply;
            }
            tokio::time::sleep(self.again).await;
        }
    }

    /// Whether the server may still be waking up. False once the next try would come too late.
    pub fn goes_on(&self) -> bool {
        let seen = *self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.is_some_and(|seen| seen.first.elapsed() + self.again < self.limit)
    }

    fn note(&self, is_asleep: bool) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let known = seen.filter(|seen| now - seen.last < FORGOTTEN);
        *seen = is_asleep.then(|| Seen { first: known.map_or(now, |seen| seen.first), last: now });
    }
}

#[cfg(test)]
mod tests;
