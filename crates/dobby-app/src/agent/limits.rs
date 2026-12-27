//! How much people can ask in chat and with `/ask`, where every question costs time on the club's endpoint and
//! keeps it awake, and how many commands they can use, which ask services with limits of their own. The docs name the same numbers (tested).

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
pub const TOO_MANY_TODAY: &str = "That was a lot of questions for one day! Please ask Dobby again later. Commands other \
     than /ask still work: try /help.";
pub const TOO_MANY_BY_ALL: &str = "The club has asked Dobby all he can answer in a day. Please try again later. Commands other \
     than /ask still work: try /help.";

/// Far more than anyone needs, so that nobody uses up a service for all.
pub const COMMANDS_PER_HOUR: usize = 60;
pub const COMMANDS_PER_DAY: usize = 200;

pub const TOO_MANY_COMMANDS_THIS_HOUR: &str =
    "That was a lot of commands! Please try again in an hour at most. /help still works.";
pub const TOO_MANY_COMMANDS_TODAY: &str = "That was a lot of commands for one day! Please try again in a few hours, or tomorrow. /help still \
     works.";

/// When people last used something, oldest first. In memory: a restart starts again at zero.
#[derive(Default)]
struct Uses(Mutex<VecDeque<(Timestamp, UserId)>>);

/// How often something was used before: by all in a day, and by this person in a day and an hour.
struct Before {
    all: usize,
    day: usize,
    hour: usize,
}

impl Uses {
    /// Counts one more, unless `refusal` says what to tell the person instead.
    fn count(
        &self,
        person: UserId,
        now: Timestamp,
        refusal: impl Fn(Before) -> Option<&'static str>,
    ) -> Option<&'static str> {
        let mut uses = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let within =
            |at: Timestamp, hours| now.duration_since(at) < SignedDuration::from_hours(hours);
        // One that is later than now was counted while the clock was wrong.
        uses.retain(|(at, _)| *at <= now && within(*at, 24));
        let own =
            |hours| uses.iter().filter(|(at, by)| *by == person && within(*at, hours)).count();
        let refused = refusal(Before { all: uses.len(), day: own(24), hour: own(1) });
        if refused.is_none() {
            uses.push_back((now, person));
        }
        refused
    }
}

/// Of the model, in chat and with `/ask` together.
#[derive(Default)]
pub struct Questions(Uses);

impl Questions {
    /// Counts one more, or returns what to tell the person instead.
    pub fn count(&self, person: UserId, now: Timestamp) -> Option<&'static str> {
        self.0.count(person, now, |before| match before {
            Before { all: ALL_PER_DAY.., .. } => Some(TOO_MANY_BY_ALL),
            Before { day: EACH_PER_DAY.., .. } => Some(TOO_MANY_TODAY),
            Before { hour: EACH_PER_HOUR.., .. } => Some(TOO_MANY_THIS_HOUR),
            _ => None,
        })
    }
}

/// Of commands that ask Discord, the dashboard or another service.
#[derive(Default)]
pub struct Commands(Uses);

impl Commands {
    /// Counts one more, or returns what to tell the person instead.
    pub fn count(&self, person: UserId, now: Timestamp) -> Option<&'static str> {
        self.0.count(person, now, |before| match before {
            Before { day: COMMANDS_PER_DAY.., .. } => Some(TOO_MANY_COMMANDS_TODAY),
            Before { hour: COMMANDS_PER_HOUR.., .. } => Some(TOO_MANY_COMMANDS_THIS_HOUR),
            _ => None,
        })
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
    fn commands_have_limits_of_their_own_for_each_person() {
        let commands = Commands::default();
        let start: Timestamp = "2026-12-26T12:00:00Z".parse().unwrap();
        let use_one = |person, hour| {
            commands.count(UserId::new(person), start + SignedDuration::from_hours(hour))
        };
        let mut used = 0;
        for (hour, in_all) in [(0, 60), (1, 120), (2, 180), (3, 200)] {
            while use_one(1, hour).is_none() {
                used += 1;
            }
            assert_eq!(used, in_all);
            let refusal =
                if hour < 3 { TOO_MANY_COMMANDS_THIS_HOUR } else { TOO_MANY_COMMANDS_TODAY };
            assert_eq!(use_one(1, hour), Some(refusal));
            assert_eq!(use_one(2, hour), None, "others can go on");
        }
        assert_eq!(use_one(1, 24), None, "the first ones are a day old");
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
        let line = format!("{COMMANDS_PER_HOUR} commands an hour and {COMMANDS_PER_DAY} a day");
        assert!(docs.contains(&line), "{line}");
    }
}
