//! In-memory stand-ins for the ports. Set the public fields through `edit`, run the code, then read
//! what it did. `fail_next` makes the next call fail once.

mod connectors;
mod dashboard;
mod discord;
mod meeting_notes;
mod model;
mod transcriber;

pub use connectors::{ConnectorsState, FakeConnectors};
pub use dashboard::{DashboardState, FakeDashboard, NoteHere};
pub use discord::{DiscordState, FakeDiscord, SentMessage};
pub use meeting_notes::{FakeMeetingNotes, MeetingNotesState};
pub use model::{FakeModel, ModelState};
pub use transcriber::{FakeTranscriber, TranscriberState};

use dobby_core::{
    Error, ErrorKind, Result,
    clock::Clock,
    redaction::{Finding, PrivateKind, Redactor},
};
use jiff::{SignedDuration, Timestamp};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The state behind a fake, and the failure waiting for its next call.
#[derive(Default)]
struct Shared<T>(Mutex<(T, Option<ErrorKind>)>);

impl<T: Default> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, (T, Option<ErrorKind>)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs one call of the port, unless it was told to fail.
    fn call<R>(&self, run: impl FnOnce(&mut T) -> Result<R>) -> Result<R> {
        let mut guard = self.lock();
        match guard.1.take() {
            Some(kind) => Err(Error::new(kind, "a fake that was told to fail")),
            None => run(&mut guard.0),
        }
    }
}

/// Adds the methods every fake has.
macro_rules! fake {
    ($fake:ident, $state:ident) => {
        impl $fake {
            /// Reads or changes the state.
            pub fn edit<R>(&self, edit: impl FnOnce(&mut $state) -> R) -> R {
                edit(&mut self.0.lock().0)
            }

            pub fn fail_next(&self, kind: dobby_core::ErrorKind) {
                self.0.lock().1 = Some(kind);
            }
        }
    };
}
use fake;

/// A clock that moves only when told to.
pub struct FakeClock(Mutex<(Timestamp, SignedDuration)>);

impl FakeClock {
    pub fn at(now: Timestamp) -> Self {
        Self(Mutex::new((now, SignedDuration::ZERO)))
    }

    fn lock(&self) -> MutexGuard<'_, (Timestamp, SignedDuration)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, now: Timestamp) {
        self.lock().0 = now;
    }

    pub fn advance(&self, by: SignedDuration) {
        self.lock().0 += by;
    }

    /// From now on it moves by this much whenever someone looks at it, as a real one moves during work.
    pub fn move_when_read(&self, by: SignedDuration) {
        self.lock().1 = by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        let mut clock = self.lock();
        let (now, by) = *clock;
        clock.0 += by;
        now
    }
}

/// Finds exactly the words it is given, as names.
#[derive(Default)]
pub struct FakeRedactor(pub Vec<String>);

impl Redactor for FakeRedactor {
    fn find(&self, text: &str) -> Vec<Finding> {
        let words = self.0.iter().filter(|word| !word.is_empty());
        words
            .flat_map(|word| text.match_indices(word.as_str()))
            .map(|(at, word)| Finding { range: at..at + word.len(), kind: PrivateKind::Name })
            .collect()
    }
}
