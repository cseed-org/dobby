//! Remembering channels, summaries, catch-up and answers with sources.
//!
//! [`sources_for`] is the one place that decides which channels an answer may draw on.

mod audience;
mod channels;
mod compare;

pub use audience::{audience, sources_for};
pub use channels::{GUILD, turn_off, turn_on};

use crate::{
    App, Feature,
    feature::EventListener,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Result,
    ports::discord::DiscordEvent,
    schedule::{MissedRun, Schedule},
};
use dobby_store::ClaimedJob;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Memory)]
}

/// Keeps the remembered channels in step with Discord.
struct Memory;

impl Feature for Memory {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(Self))
    }

    fn jobs(&self) -> Vec<JobSpec> {
        let everyday = |name, when, handler| JobSpec {
            name,
            when,
            missed: MissedRun::RunOnce,
            max_attempts: 5,
            runner: Runner::Everyday,
            handler,
        };
        let every_hour = Schedule::Minutes { minutes: 60 };
        let every_week = Schedule::Minutes { minutes: 7 * 24 * 60 };
        vec![
            everyday("memory_expire", When::Every(every_hour), Box::new(Expire)),
            everyday("memory_recheck", When::Every(every_week), Box::new(Recheck)),
            everyday(compare::JOB, When::OnDemand, Box::new(compare::Compare)),
        ]
    }
}

#[async_trait]
impl EventListener for Memory {
    async fn hear(&self, app: &App, event: &DiscordEvent) -> Result<()> {
        let (messages, now) = (app.services.store.messages(), app.now());
        match event {
            DiscordEvent::Posted(message) => {
                // Dobby hears of a thread by its first message, so it may have missed some.
                for thread in messages.save(vec![message.clone()], now).await? {
                    compare::plan(app, thread, compare::Reach::Kept).await?;
                }
                Ok(())
            }
            DiscordEvent::Edited(message) => messages.edit(message.clone(), now).await,
            DiscordEvent::Deleted { channel, messages: gone } => {
                messages.delete(*channel, gone.clone(), now).await
            }
            DiscordEvent::ChannelDeleted { channel } => {
                messages.delete_channel(*channel, now).await
            }
            DiscordEvent::Reconnected => compare::plan_all(app, compare::Reach::Kept).await,
        }
    }
}

/// Removes messages after 90 days.
struct Expire;

#[async_trait]
impl JobHandler for Expire {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let messages = app.services.store.messages();
        let removed = messages.expire(app.now()).await?;
        if removed > 0 {
            tracing::info!(removed, "removed messages after 90 days");
        }
        // After a restore nothing may have asked for this yet.
        if messages.has_unchecked().await? {
            compare::plan_all(app, compare::Reach::Everything).await?;
        }
        Ok(())
    }
}

/// Finds deletions of messages that only a summary still points to, if Dobby was offline for them.
struct Recheck;

#[async_trait]
impl JobHandler for Recheck {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        compare::plan_all(app, compare::Reach::Everything).await
    }
}
