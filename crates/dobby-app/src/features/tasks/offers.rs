//! The DM that asks someone to take tasks. It shows who asks, and nothing they wrote but the title.

use super::{ACCESS, text, today};
use crate::{App, features::reminders, jobs::JobHandler};
use async_trait::async_trait;
use dobby_core::{Error, ErrorKind, Result, ids::UserId, ports::discord::Destination};
use dobby_store::{
    ClaimedJob, RESTORED_AT,
    tasks::{BETWEEN_OFFER_DMS, MAX_OFFERS_IN_A_DM},
};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;

pub(super) const JOB: &str = "task_offers";
/// When Discord was away for longer than the job's own retries.
const TRY_AGAIN_AFTER: SignedDuration = SignedDuration::from_hours(1);

/// When Dobby may send this person the next DM with offers: not in quiet hours, and not soon after
/// the last one.
pub(super) async fn next_dm(app: &App, person: UserId) -> Result<Timestamp> {
    let now = app.now();
    let last = app.services.store.tasks().reachable(person).await?.asked_at;
    let earliest = last.map_or(now, |last| now.max(last + BETWEEN_OFFER_DMS));
    reminders::next_allowed(earliest, &app.time_zone().await?)
}

/// Sends what is offered to the person as soon as [`next_dm`] allows. In one DM, however many there
/// are and whoever they are from.
pub(super) async fn plan(app: &App, person: UserId) -> Result<()> {
    plan_at(app, person, next_dm(app, person).await?).await
}

/// The run sends all that waits by then, so one for each time is enough.
async fn plan_at(app: &App, person: UserId, at: Timestamp) -> Result<()> {
    app.add_job(JOB, format!("{JOB}:{person}"), at, at, json!({"person": person})).await.map(drop)
}

pub(super) struct SendOffers;

#[async_trait]
impl JobHandler for SendOffers {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()> {
        let person = serde_json::from_value(job.payload["person"].clone())
            .map_err(|error| Error::internal("reading whom to ask").caused_by(error))?;
        let sent = send(app, person).await;
        if let Err(error) = &sent
            && error.kind().may_pass()
            && job.attempt >= job.max_attempts
        {
            // Nothing else would send what still waits.
            plan_at(app, person, app.now() + TRY_AGAIN_AFTER).await?;
        }
        sent
    }
}

async fn send(app: &App, person: UserId) -> Result<()> {
    let now = app.now();
    if next_dm(app, person).await? > now {
        // Dobby was off at the planned time, or another run was first.
        return plan(app, person).await;
    }
    if app.access_level(person, None).await? < ACCESS {
        return Ok(());
    }
    let (tasks, today) = (app.services.store.tasks(), today(app).await?);
    let restored_at = app.services.store.settings().get(&RESTORED_AT).await?;
    let offered = tasks.claim_offers(person, restored_at, now).await?;
    if offered.is_empty() {
        return Ok(());
    }
    let message = match text::offer_dm(app, &offered, today).await {
        Ok(message) => message,
        Err(error) => {
            tasks.release_offers(person, offered).await?;
            return Err(error);
        }
    };
    match app.services.discord.send(Destination::Person(person), &message).await {
        // There may be more than one DM holds.
        Ok(_) if offered.len() == MAX_OFFERS_IN_A_DM => plan(app, person).await,
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::Unreachable => tasks.dms_closed(person, now).await,
        Err(error) => {
            if reminders::surely_not_sent(&error, &message) {
                tasks.release_offers(person, offered).await?;
            }
            Err(error)
        }
    }
}
