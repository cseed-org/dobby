//! Remembering channels, summaries, catch-up and answers with sources.
//!
//! [`sources_for`] is the one place that decides which channels an answer may draw on.

mod ask;
mod audience;
mod catch_up;
mod channels;
mod compare;
mod grouping;
mod links;
mod sources;
mod summarize;

pub use ask::TOOL as ASK_TOOL;
pub use audience::{audience, sources_for};
pub use channels::{GUILD, turn_off, turn_on};

use crate::{
    App, Feature, HelpEntry,
    command::CommandSpec,
    feature::EventListener,
    jobs::{JobHandler, JobSpec, Runner, When},
    tool::ToolSpec,
};
use async_trait::async_trait;
use dobby_core::{
    Result,
    access::AccessLevel,
    output::Visibility,
    ports::discord::DiscordEvent,
    schedule::{MissedRun, Schedule},
};
use dobby_store::ClaimedJob;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Memory)]
}

/// Which channels someone gets answers from depends on Discord's permissions, not on this.
const ACCESS: AccessLevel = AccessLevel::Officer;

/// Keeps the remembered channels in step with Discord, and answers from them.
struct Memory;

impl Feature for Memory {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn help(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry {
                usage: "/catchup [period] [channel]",
                description: "What happened lately in the channels you can see. Only you see it",
                access: ACCESS,
            },
            HelpEntry {
                usage: "/ask question",
                description: "Ask what was said or decided. Only you see the answer",
                access: ACCESS,
            },
        ]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        let private = Visibility::Private;
        vec![
            CommandSpec::new::<catch_up::CatchUp>(ACCESS, private, catch_up::CatchUpCommand),
            CommandSpec::new::<ask::Ask>(ACCESS, private, ask::AskCommand),
        ]
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ask::tool(ACCESS)]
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
            JobSpec {
                name: summarize::JOB,
                when: When::Every(Schedule::Minutes { minutes: 10 }),
                missed: MissedRun::RunOnce,
                // The next run does what this one could not.
                max_attempts: 1,
                runner: Runner::Model,
                handler: Box::new(summarize::Summarize),
            },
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
