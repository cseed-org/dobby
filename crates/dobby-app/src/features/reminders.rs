//! Reminders by DM, and the hours in which Dobby sends none.

use crate::Feature;
use dobby_core::{Error, Result, output::Message};
use jiff::{Timestamp, civil, tz::TimeZone};

/// In the club's time zone. Before and after these, Dobby sends no DM by itself.
const FIRST_HOUR: i8 = 9;
const LAST_HOUR: i8 = 21;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![]
}

/// Whether nobody saw any of it. Of a long message, the first part may have arrived.
pub(super) fn surely_not_sent(error: &Error, message: &Message) -> bool {
    error.kind().had_no_effect() && message.split().len() == 1
}

/// `now`, or the end of the quiet hours if they are on.
pub(super) fn next_allowed(now: Timestamp, zone: &TimeZone) -> Result<Timestamp> {
    let failed = |error| Error::internal("working out quiet hours").caused_by(error);
    let local = now.to_zoned_datetime(zone.clone());
    if (FIRST_HOUR..LAST_HOUR).contains(&local.hour()) {
        return Ok(now);
    }
    let mut day = local.date();
    if local.hour() >= LAST_HOUR {
        day = day.tomorrow().map_err(failed)?;
    }
    let morning = day.to_datetime(civil::time(FIRST_HOUR, 0, 0, 0));
    Ok(morning.to_zoned_datetime(zone.clone()).map_err(failed)?.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_follow_the_local_clock_across_daylight_saving() {
        let zone = TimeZone::get("America/Los_Angeles").unwrap();
        let next = |now: &str| next_allowed(now.parse().unwrap(), &zone).unwrap().to_string();
        for (now, allowed) in [
            // 9:00 and 20:59 are fine, 8:59 and 21:00 are not.
            ("2026-12-26T17:00:00Z", "2026-12-26T17:00:00Z"),
            ("2026-12-27T04:59:59Z", "2026-12-27T04:59:59Z"),
            ("2026-12-26T16:59:59Z", "2026-12-26T17:00:00Z"),
            ("2026-12-27T05:00:00Z", "2026-12-27T17:00:00Z"),
            // The night the clocks go forward has 11 quiet hours, the one they go back has 13.
            ("2026-03-08T05:00:00Z", "2026-03-08T16:00:00Z"),
            ("2026-03-08T10:30:00Z", "2026-03-08T16:00:00Z"),
            ("2026-11-01T04:00:00Z", "2026-11-01T17:00:00Z"),
            ("2026-11-01T09:30:00Z", "2026-11-01T17:00:00Z"),
        ] {
            assert_eq!(next(now), allowed, "{now}");
        }
    }
}
