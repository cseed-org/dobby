//! All officers share the 120 reads a minute of Dobby's token. Each request that is sent for a person
//! counts, also another page and another try, so that nobody uses up everyone's share.
//!
//! Writes need no limit here. Each is confirmed by a person, and the dashboard allows an officer at
//! most half of the token's 20 a minute.

use dobby_core::{Error, ErrorKind, Result, clock::Clock, ids::UserId};
use jiff::{SignedDuration, Timestamp};
use std::sync::{Arc, Mutex, PoisonError};

const MINUTE: SignedDuration = SignedDuration::from_mins(1);
/// Reads a minute for one person, and for all people together. The rest is for Dobby's own jobs.
const PER_PERSON: usize = 20;
const PER_EVERYONE: usize = 90;

pub struct Limits {
    clock: Arc<dyn Clock>,
    /// Over the last minute.
    reads: Mutex<Vec<(Timestamp, UserId)>>,
}

impl Limits {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, reads: Mutex::default() }
    }

    /// Call it before each request.
    pub fn spend(&self, person: UserId) -> Result<()> {
        let now = self.clock.now();
        let mut reads = self.reads.lock().unwrap_or_else(PoisonError::into_inner);
        // A clock that was set back must not lock anyone out.
        reads.retain(|(then, _)| *then <= now && now.duration_since(*then) < MINUTE);
        if reads.iter().filter(|(_, who)| *who == person).count() >= PER_PERSON {
            let error = Error::new(ErrorKind::RateLimited, "asking the dashboard: one person");
            return Err(error.told("That was a lot at once. Try again in a minute."));
        }
        if reads.len() >= PER_EVERYONE {
            return Err(Error::new(ErrorKind::RateLimited, "asking the dashboard: everyone"));
        }
        reads.push((now, person));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
