//! How much people can ask in chat and with `/ask`. Every question costs time on the club's endpoint, and keeps it
//! awake. The docs name the same numbers (tested).

use dobby_core::ids::UserId;
use jiff::{SignedDuration, Timestamp};
use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
};

pub const EACH_PER_HOUR: usize = 20;
pub const EACH_PER_DAY: usize = 60;
pub const ALL_PER_DAY: usize = 300;

pub const TOO_MANY_THIS_HOUR: &str = "That was a lot of questions! Dobby needs a rest from you for up to an hour. Commands other \
     than /ask still work: try /help.";
pub const TOO_MANY_TODAY: &str = "That was a lot of questions for one day! Please ask Dobby again tomorrow. Commands other \
     than /ask still work: try /help.";
pub const TOO_MANY_BY_ALL: &str = "The club has asked Dobby all he can answer in a day. Please try again later. Commands other \
     than /ask still work: try /help.";

/// When the last questions were asked, oldest first. In memory: a restart starts again at zero.
#[derive(Default)]
pub struct Questions(Mutex<VecDeque<(Timestamp, UserId)>>);

impl Questions {
    /// Counts one more, or returns what to tell the person instead.
    pub fn count(&self, person: UserId, now: Timestamp) -> Option<&'static str> {
        let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let within =
            |at: Timestamp, hours| now.duration_since(at) < SignedDuration::from_hours(hours);
        // One that is later than now was counted while the clock was wrong.
        asked.retain(|(at, _)| *at <= now && within(*at, 24));
        if asked.len() >= ALL_PER_DAY {
            return Some(TOO_MANY_BY_ALL);
        }
        let own =
            |hours| asked.iter().filter(|(at, by)| *by == person && within(*at, hours)).count();
        if own(24) >= EACH_PER_DAY {
            return Some(TOO_MANY_TODAY);
        }
        if own(1) >= EACH_PER_HOUR {
            return Some(TOO_MANY_THIS_HOUR);
        }
        asked.push_back((now, person));
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_person_and_the_club_have_limits_that_pass() {
        let questions = Questions::default();
        let start: Timestamp = "2026-12-26T12:00:00Z".parse().unwrap();
        let at = |minutes| start + SignedDuration::from_mins(minutes);
        let ask = |person, minutes| questions.count(UserId::new(person), at(minutes));
        for hour in 0..3 {
            for _ in 0..EACH_PER_HOUR {
                assert_eq!(ask(1, hour * 60), None);
            }
            // A refused question does not count.
            let refusal = if hour < 2 { TOO_MANY_THIS_HOUR } else { TOO_MANY_TODAY };
            assert_eq!(ask(1, hour * 60 + 59), Some(refusal));
        }
        assert_eq!(ask(1, 23 * 60), Some(TOO_MANY_TODAY));
        for person in 0..(ALL_PER_DAY - EACH_PER_DAY) as u64 {
            assert_eq!(ask(100 + person, 23 * 60), None, "others can still ask");
        }
        assert_eq!(ask(2, 23 * 60), Some(TOO_MANY_BY_ALL));
        assert_eq!(ask(1, 24 * 60), None, "the first ones are a day old");
    }

    #[test]
    fn a_clock_that_was_ahead_locks_nobody_out() {
        let questions = Questions::default();
        let now: Timestamp = "2026-12-26T12:00:00Z".parse().unwrap();
        for _ in 0..EACH_PER_HOUR {
            questions.count(UserId::new(1), now + SignedDuration::from_hours(9));
        }
        assert_eq!(questions.count(UserId::new(1), now), None);
    }

    #[test]
    fn the_docs_name_the_same_numbers() {
        let docs = include_str!("../../../../docs/configuration.md");
        let line = format!(
            "{EACH_PER_HOUR} questions an hour and {EACH_PER_DAY} a day for each person, and {ALL_PER_DAY} a day"
        );
        assert!(docs.contains(&line), "{line}");
    }
}
