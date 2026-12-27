//! When jobs run. A schedule is a local wall-clock time in a named zone; each run is a UTC instant.

use crate::{Error, ErrorKind, Result};
use jiff::{SignedDuration, Timestamp, civil, tz::TimeZone};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl From<civil::Weekday> for Weekday {
    fn from(day: civil::Weekday) -> Self {
        match day {
            civil::Weekday::Monday => Self::Monday,
            civil::Weekday::Tuesday => Self::Tuesday,
            civil::Weekday::Wednesday => Self::Wednesday,
            civil::Weekday::Thursday => Self::Thursday,
            civil::Weekday::Friday => Self::Friday,
            civil::Weekday::Saturday => Self::Saturday,
            civil::Weekday::Sunday => Self::Sunday,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "every", rename_all = "snake_case")]
pub enum Schedule {
    /// Every so many minutes, counted from the hour in UTC, whatever the local time.
    Minutes {
        minutes: u32,
    },
    Day {
        /// IANA name, for example `America/Los_Angeles`.
        zone: String,
        time: civil::Time,
    },
    Week {
        zone: String,
        day: Weekday,
        time: civil::Time,
    },
}

impl Schedule {
    /// The first run after `after`. When clocks jump forward over the time, it runs that much
    /// later; when they go back over it, it runs the first time only.
    pub fn next_after(&self, after: Timestamp) -> Result<Timestamp> {
        let (zone, wanted, time) = match self {
            Self::Minutes { minutes } => return next_interval(after, *minutes),
            Self::Day { zone, time } => (zone, None, *time),
            Self::Week { zone, day, time } => (zone, Some(*day), *time),
        };
        let zone = TimeZone::get(zone).map_err(|error| invalid().caused_by(error))?;
        let mut date = after.to_zoned_datetime(zone.clone()).date();
        // Eight days always hold one of each weekday after today's time has passed.
        for _ in 0..=8 {
            if wanted.is_none_or(|day| day == date.weekday().into()) {
                let run = date
                    .to_datetime(time)
                    .to_zoned_datetime(zone.clone())
                    .map_err(|error| invalid().caused_by(error))?
                    .timestamp();
                if run > after {
                    return Ok(run);
                }
            }
            date = date.tomorrow().map_err(|error| invalid().caused_by(error))?;
        }
        Err(invalid())
    }
}

fn invalid() -> Error {
    Error::new(ErrorKind::InvalidInput, "working out a schedule")
}

fn next_interval(after: Timestamp, minutes: u32) -> Result<Timestamp> {
    let step = i64::from(minutes) * 60;
    if step == 0 {
        return Err(invalid());
    }
    let next = (after.as_second().div_euclid(step) + 1) * step;
    Timestamp::from_second(next).map_err(|error| invalid().caused_by(error))
}

/// What to do with a run whose time passed while Dobby was off or busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissedRun {
    /// Only useful on time.
    Skip,
    /// Run once, however late. Several missed runs still make one.
    RunOnce,
    /// Run if at most this many hours late.
    RunWithinHours(u32),
}

impl MissedRun {
    /// A run this late still counts as on time.
    pub const ON_TIME: SignedDuration = SignedDuration::from_mins(5);

    pub fn should_run(self, due: Timestamp, now: Timestamp) -> bool {
        let late = now.duration_since(due);
        late <= Self::ON_TIME
            || match self {
                Self::Skip => false,
                Self::RunOnce => true,
                Self::RunWithinHours(hours) => late <= SignedDuration::from_hours(hours.into()),
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn daily(hour: i8, minute: i8) -> Schedule {
        Schedule::Day { zone: "America/Los_Angeles".into(), time: civil::time(hour, minute, 0, 0) }
    }

    #[test]
    fn local_time_holds_across_daylight_saving() {
        let nine = daily(9, 0);
        assert_eq!(
            nine.next_after(at("2026-03-07T17:00:00Z")).unwrap(),
            at("2026-03-08T16:00:00Z")
        );
        assert_eq!(
            nine.next_after(at("2026-10-31T16:00:00Z")).unwrap(),
            at("2026-11-01T17:00:00Z")
        );
    }

    #[test]
    fn a_skipped_hour_runs_late_and_a_repeated_hour_runs_once() {
        let skipped = daily(2, 30).next_after(at("2026-03-08T08:00:00Z")).unwrap();
        assert_eq!(skipped, at("2026-03-08T10:30:00Z"), "3:30 local");
        let first = daily(1, 30).next_after(at("2026-11-01T07:00:00Z")).unwrap();
        assert_eq!(first, at("2026-11-01T08:30:00Z"), "the first 1:30");
        assert_eq!(daily(1, 30).next_after(first).unwrap(), at("2026-11-02T09:30:00Z"));
    }

    #[test]
    fn weekly_waits_for_its_day() {
        let digest = Schedule::Week {
            zone: "America/Los_Angeles".into(),
            day: Weekday::Monday,
            time: civil::time(9, 0, 0, 0),
        };
        let first = digest.next_after(at("2026-12-26T12:00:00Z")).unwrap();
        assert_eq!(first, at("2026-12-28T17:00:00Z"));
        assert_eq!(digest.next_after(first).unwrap(), at("2027-01-04T17:00:00Z"));
    }

    #[test]
    fn intervals_line_up_and_zero_is_refused() {
        let quarter = Schedule::Minutes { minutes: 15 };
        assert_eq!(
            quarter.next_after(at("2026-01-01T00:15:00Z")).unwrap(),
            at("2026-01-01T00:30:00Z")
        );
        assert!(Schedule::Minutes { minutes: 0 }.next_after(Timestamp::UNIX_EPOCH).is_err());
        let nowhere = Schedule::Day { zone: "Mars/Base".into(), time: civil::Time::midnight() };
        assert_eq!(
            nowhere.next_after(Timestamp::UNIX_EPOCH).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }

    proptest::proptest! {
        #[test]
        fn a_daily_run_comes_once_a_local_day(start in 0_i64..4_000_000_000, hour in 0_i8..24, minute in 0_i8..60) {
            let schedule = daily(hour, minute);
            let zone = TimeZone::get("America/Los_Angeles").unwrap();
            let mut last = Timestamp::from_second(start).unwrap();
            let mut day = None;
            for _ in 0..5 {
                let next = schedule.next_after(last).unwrap();
                proptest::prop_assert!(next > last);
                proptest::prop_assert!(next.duration_since(last) <= SignedDuration::from_hours(25));
                let date = next.to_zoned_datetime(zone.clone()).date();
                proptest::prop_assert!(day.is_none_or(|day: civil::Date| day.tomorrow().unwrap() == date));
                (last, day) = (next, Some(date));
            }
        }
    }

    #[test]
    fn missed_runs_follow_the_policy() {
        let due = at("2026-01-01T00:00:00Z");
        let (soon, later, next_day) =
            (at("2026-01-01T00:04:00Z"), at("2026-01-01T03:00:00Z"), at("2026-01-02T00:00:00Z"));
        assert!(MissedRun::Skip.should_run(due, soon));
        assert!(!MissedRun::Skip.should_run(due, later));
        assert!(MissedRun::RunOnce.should_run(due, next_day));
        assert!(MissedRun::RunWithinHours(3).should_run(due, later));
        assert!(!MissedRun::RunWithinHours(3).should_run(due, next_day));
    }

    #[test]
    fn schedules_read_well_as_settings() {
        let json = serde_json::to_string(&daily(9, 0)).unwrap();
        assert_eq!(json, r#"{"every":"day","zone":"America/Los_Angeles","time":"09:00:00"}"#);
        assert_eq!(serde_json::from_str::<Schedule>(&json).unwrap(), daily(9, 0));
    }
}
