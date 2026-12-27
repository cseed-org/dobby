//! Whether the parts work that Dobby can't do without, for the dashboard. Each part notes it where it
//! is used. Nothing is asked only to find out.

use dobby_core::{ErrorKind, ports::dashboard::Check};
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// Discord ends connections now and then, and Dobby is back in seconds.
const SHORT: Duration = Duration::from_secs(2 * 60);
const FAILURES: u32 = 3;

pub struct Checks(Mutex<State>);

struct State {
    discord: Link,
    feed: InARow,
    model: InARow,
}

enum Link {
    Connected,
    Lost { since: Instant, was_there: bool },
}

/// Broken only after several failures in a row. Not known until then, or until it worked.
#[derive(Default)]
struct InARow {
    failures: u32,
    works: Option<bool>,
}

impl InARow {
    fn note(&mut self, works: bool) {
        self.failures = if works { 0 } else { self.failures.saturating_add(1) };
        if works || self.failures >= FAILURES {
            self.works = Some(works);
        }
    }
}

impl Default for Checks {
    fn default() -> Self {
        Self(Mutex::new(State {
            discord: Link::Lost { since: Instant::now(), was_there: false },
            feed: InARow::default(),
            model: InARow::default(),
        }))
    }
}

impl Checks {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For the live connection, whenever something happens there.
    pub fn discord(&self, is_connected: bool) {
        let mut state = self.state();
        match (&state.discord, is_connected) {
            (_, true) => state.discord = Link::Connected,
            (Link::Connected, false) => {
                state.discord = Link::Lost { since: Instant::now(), was_there: true };
            }
            (Link::Lost { .. }, false) => {}
        }
    }

    /// Whether the dashboard's changes could be read.
    pub(crate) fn feed(&self, works: bool) {
        self.state().feed.note(works);
    }

    /// Whether the dashboard's list of changes can be read. `None` until that is known.
    pub fn feed_works(&self) -> Option<bool> {
        self.state().feed.works
    }

    /// How a question to the model ended. One that is asleep or slow, or that has reached its limit for
    /// today, is not broken. Neither is one that turns down a question it can't take, such as one that is
    /// too long: that is `Internal`.
    pub(crate) fn model(&self, failure: Option<ErrorKind>) {
        use ErrorKind::{Internal, RateLimited, Timeout};
        if !matches!(failure, Some(Timeout | RateLimited | Internal)) {
            self.state().model.note(failure.is_none());
        }
    }

    /// Without what isn't known yet.
    pub(super) fn all(&self, database: bool) -> Vec<Check> {
        let state = self.state();
        let discord = match state.discord {
            Link::Connected => Some(true),
            Link::Lost { since, .. } if since.elapsed() >= SHORT => Some(false),
            Link::Lost { was_there, .. } => was_there.then_some(true),
        };
        let found = [
            ("discord", discord),
            ("database", Some(database)),
            ("feed", state.feed.works),
            ("model", state.model.works),
        ];
        found.into_iter().filter_map(|(name, ok)| Some(Check { name, ok: ok? })).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(checks: &Checks, name: &str) -> Option<bool> {
        checks.all(true).into_iter().find(|check| check.name == name).map(|check| check.ok)
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_long_loss_of_discord_counts() {
        let checks = Checks::default();
        assert_eq!(of(&checks, "discord"), None, "it is still connecting");
        tokio::time::advance(SHORT).await;
        assert_eq!(of(&checks, "discord"), Some(false), "it never got there");
        checks.discord(true);
        assert_eq!(of(&checks, "discord"), Some(true));

        checks.discord(false);
        tokio::time::advance(SHORT / 2).await;
        assert_eq!(of(&checks, "discord"), Some(true), "a short one is usual");
        // Each failed try to connect says it again.
        checks.discord(false);
        tokio::time::advance(SHORT / 2).await;
        assert_eq!(of(&checks, "discord"), Some(false));
        checks.discord(true);
        assert_eq!(of(&checks, "discord"), Some(true));
    }

    #[test]
    fn three_failures_in_a_row_count_and_one_success_ends_them() {
        let checks = Checks::default();
        for works in [false, false] {
            checks.feed(works);
        }
        assert_eq!(of(&checks, "feed"), None, "two say nothing yet");
        checks.feed(true);
        for works in [false, false] {
            checks.feed(works);
        }
        assert_eq!(of(&checks, "feed"), Some(true));
        checks.feed(false);
        assert_eq!(of(&checks, "feed"), Some(false));
        checks.feed(true);
        assert_eq!(of(&checks, "feed"), Some(true));
    }

    #[test]
    fn a_model_that_sleeps_reached_its_limit_or_turns_a_question_down_is_not_broken() {
        let checks = Checks::default();
        for kind in [ErrorKind::Timeout, ErrorKind::RateLimited, ErrorKind::Internal].repeat(3) {
            checks.model(Some(kind));
        }
        assert_eq!(of(&checks, "model"), None);
        checks.model(None);
        for _ in 0..FAILURES {
            assert_eq!(of(&checks, "model"), Some(true));
            checks.model(Some(ErrorKind::Unavailable));
            // It says nothing about the others.
            checks.model(Some(ErrorKind::Timeout));
        }
        assert_eq!(of(&checks, "model"), Some(false));
    }

    #[test]
    fn the_names_are_those_the_dashboard_knows() {
        let checks = Checks::default();
        checks.discord(true);
        checks.feed(true);
        checks.model(None);
        let all = checks.all(false);
        let names: Vec<_> = all.iter().map(|check| check.name).collect();
        assert_eq!(names, ["discord", "database", "feed", "model"]);
        assert!(!all[1].ok);
    }
}
