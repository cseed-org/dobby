//! The daily reminder: one DM with the person's own tasks that are due tomorrow or today, or were
//! snoozed until today. None in the quiet hours.
//!
//! Dobby looks twice an hour instead of once at 9:00. So one that was off in the morning sends it later
//! that day, and a failed DM gets another try.

use super::tasks::{ACCESS, text, today};
use crate::{
    App, Feature,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::UserId,
    output::Message,
    ports::discord::Destination,
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, RESTORED_AT, tasks::Task};
use jiff::{
    Timestamp,
    civil::{self, Date},
    tz::TimeZone,
};

/// In the club's time zone. Before and after these, Dobby sends no DM by itself.
const FIRST_HOUR: i8 = 9;
const LAST_HOUR: i8 = 21;

/// Three buttons each, and one to stop the DMs: Discord allows 25.
const TASKS_WITH_BUTTONS: usize = 8;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Reminders)]
}

struct Reminders;

impl Feature for Reminders {
    fn name(&self) -> &'static str {
        "reminders"
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "reminders",
            when: When::Every(Schedule::Minutes { minutes: 30 }),
            missed: MissedRun::RunOnce,
            // Safe to repeat: each person's reminder is claimed before it is sent.
            max_attempts: 3,
            runner: Runner::Everyday,
            handler: Box::new(Remind),
        }]
    }
}

struct Remind;

#[async_trait]
impl JobHandler for Remind {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let (zone, today) = (app.time_zone().await?, today(app).await?);
        let tasks = app.services.store.tasks();
        if let Some(at) = app.services.store.settings().get(&RESTORED_AT).await? {
            tasks.skip_reminders(at.to_zoned_datetime(zone.clone()).date()).await?;
        }
        for person in tasks.to_remind(today).await? {
            // For each person: a long round may reach the evening.
            let now = app.now();
            if next_allowed(now, &zone)? > now {
                return Ok(());
            }
            // One person's trouble is not the next one's. The next round tries again what it can.
            if let Err(error) = remind(app, person, today).await {
                tracing::warn!(%error, "a reminder could not be sent");
            }
        }
        Ok(())
    }
}

async fn remind(app: &App, person: UserId, today: Date) -> Result<()> {
    // Also someone who left, or is no officer any more.
    if app.access_level(person, None).await? < ACCESS {
        return Ok(());
    }
    let tasks = app.services.store.tasks();
    let due = tasks.claim_reminders(person, today).await?;
    if due.is_empty() {
        return Ok(());
    }
    let message = match reminder(&due, today) {
        Ok(message) => message,
        Err(error) => {
            tasks.release_reminders(person, due, today).await?;
            return Err(error);
        }
    };
    match app.services.discord.send(Destination::Person(person), &message).await {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::Unreachable => {
            tasks.dms_closed(person, app.now()).await
        }
        Err(error) => {
            if surely_not_sent(&error, &message) {
                tasks.release_reminders(person, due, today).await?;
            }
            Err(error)
        }
    }
}

/// Whether nobody saw any of it. Of a long message, the first part may have arrived.
pub(super) fn surely_not_sent(error: &Error, message: &Message) -> bool {
    error.kind().had_no_effect() && message.split().len() == 1
}

fn reminder(tasks: &[Task], today: Date) -> Result<Message> {
    let lines: String =
        tasks.iter().map(|task| format!("\n- {}", text::line(task, today))).collect();
    let message = Message::new(format!("Your tasks:{lines}"));
    let with_buttons = tasks.iter().take(TASKS_WITH_BUTTONS);
    let message = with_buttons.into_iter().try_fold(message, text::owner_buttons)?;
    Ok(message.button(text::mute_button()?))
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
