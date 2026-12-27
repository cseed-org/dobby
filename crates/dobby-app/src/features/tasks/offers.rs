//! The DM that asks someone to take a task. It shows who asks and nothing they wrote but the title.

use super::{ACCESS, text, today};
use crate::{App, features::reminders, jobs::JobHandler};
use async_trait::async_trait;
use dobby_core::{Error, ErrorKind, Result, ids::UserId, ports::discord::Destination};
use dobby_store::{ClaimedJob, RESTORED_AT};
use serde_json::json;

pub(super) const JOB: &str = "task_offers";

/// Sends what is offered to the person, now or after quiet hours. In one DM, however many there are.
pub(super) async fn plan(app: &App, person: UserId) -> Result<()> {
    let now = app.now();
    let at = reminders::next_allowed(now, &app.time_zone().await?)?;
    // A run that is still to come sends this one too. The time tells it from one that is over.
    app.add_job(JOB, format!("{JOB}:{person}"), now, at, json!({"person": person})).await.map(drop)
}

pub(super) struct SendOffers;

#[async_trait]
impl JobHandler for SendOffers {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()> {
        let person = serde_json::from_value(job.payload["person"].clone())
            .map_err(|error| Error::internal("reading whom to ask").caused_by(error))?;
        let now = app.now();
        if reminders::next_allowed(now, &app.time_zone().await?)? > now {
            // Dobby was off at the planned time.
            return plan(app, person).await;
        }
        if app.access_level(person, None).await? < ACCESS {
            return Ok(());
        }
        let (tasks, today) = (app.services.store.tasks(), today(app).await?);
        let restored_at = app.services.store.settings().get(&RESTORED_AT).await?;
        loop {
            let offered = tasks.claim_offers(person, restored_at, now).await?;
            if offered.is_empty() {
                return Ok(());
            }
            let sent = match text::offers(app, &offered, today).await {
                Ok(message) => {
                    app.services.discord.send(Destination::Person(person), &message).await
                }
                // Nothing was sent yet, whatever went wrong.
                Err(error) => Err(error.with_kind(ErrorKind::RateLimited)),
            };
            match sent {
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::Unreachable => {
                    return tasks.dms_closed(person, now).await;
                }
                Err(error) => {
                    if error.kind().had_no_effect() {
                        tasks.release_offers(offered).await?;
                    }
                    return Err(error);
                }
            }
        }
    }
}
