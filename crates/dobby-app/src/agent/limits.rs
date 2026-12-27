//! How much people can ask in chat. Every question costs time on the club's endpoint, and keeps it
//! awake. The docs name the same numbers (tested).

use dobby_core::ids::UserId;
use jiff::{SignedDuration, Timestamp};
use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
};

pub const EACH_PER_HOUR: usize = 20;
pub const ALL_PER_DAY: usize = 300;

pub const TOO_MANY_BY_ONE: &str = "That was a lot of questions! Dobby needs a rest from you for up to an hour. Commands still work: \
     try /help.";
pub const TOO_MANY_BY_ALL: &str = "The club has asked Dobby all he can answer in a day. Please try again later. Commands still work: \
     try /help.";

/// When the last questions were asked, oldest first. In memory: a restart starts again at zero.
#[derive(Default)]
pub struct Questions(Mutex<VecDeque<(Timestamp, UserId)>>);

impl Questions {
    /// Counts one more, or returns what to tell the person instead.
    pub fn count(&self, person: UserId, now: Timestamp) -> Option<&'static str> {
        let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let within =
            |at: Timestamp, hours| now.duration_since(at) < SignedDuration::from_hours(hours);
        asked.retain(|(at, _)| within(*at, 24));
        if asked.len() >= ALL_PER_DAY {
            return Some(TOO_MANY_BY_ALL);
        }
        let own = asked.iter().filter(|(at, by)| *by == person && within(*at, 1)).count();
        if own >= EACH_PER_HOUR {
            return Some(TOO_MANY_BY_ONE);
        }
        asked.push_back((now, person));
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_person_and_the_club_have_a_limit_that_passes() {
        let questions = Questions::default();
        let start: Timestamp = "2026-12-26T12:00:00Z".parse().unwrap();
        let at = |minutes| start + SignedDuration::from_mins(minutes);
        let ask = |person, minutes| questions.count(UserId::new(person), at(minutes));
        for _ in 0..EACH_PER_HOUR {
            assert_eq!(ask(1, 0), None);
        }
        assert_eq!(ask(1, 59), Some(TOO_MANY_BY_ONE));
        assert_eq!(ask(2, 59), None, "others can still ask");
        assert_eq!(ask(1, 60), None, "a refused question did not count");

        for person in 22..ALL_PER_DAY as u64 {
            assert_eq!(ask(person, 61), None);
        }
        assert_eq!(ask(3, 62), Some(TOO_MANY_BY_ALL));
        assert_eq!(ask(3, 24 * 60), None, "the first ones are a day old");
    }

    #[test]
    fn the_docs_name_the_same_numbers() {
        let docs = include_str!("../../../../docs/configuration.md");
        let line =
            format!("{EACH_PER_HOUR} questions an hour for each person and {ALL_PER_DAY} a day");
        assert!(docs.contains(&line), "{line}");
    }
}
