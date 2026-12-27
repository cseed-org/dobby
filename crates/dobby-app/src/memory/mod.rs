//! Remembering channels, summaries, catch-up and answers with sources.
//!
//! [`sources_for`] is the one place that decides which channels an answer may draw on.

mod ask;
mod audience;
pub(crate) mod budget;
mod catch_up;
mod channels;
mod compare;
mod grouping;
pub(crate) mod links;
pub(crate) mod sources;
mod summarize;

pub use ask::TOOL as ASK_TOOL;
pub use audience::{audience, sources_for};
pub use channels::{GUILD, keep_relay_out, turn_off, turn_on};
pub(crate) use summarize::is_model_away;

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
use dobby_store::{ClaimedJob, Expired};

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
        let job = |name, when, runner, handler| JobSpec {
            name,
            when,
            missed: MissedRun::RunOnce,
            max_attempts: 5,
            runner,
            handler,
        };
        let every = |hours: u32| When::Every(Schedule::Minutes { minutes: hours * 60 });
        let everyday = |name, when, handler| job(name, when, Runner::Everyday, handler);
        let recheck = |reach| Box::new(Recheck(reach));
        let summaries = summarize::Summarize::default();
        // The next run does what one could not.
        let summarize = |name, when| JobSpec {
            max_attempts: 1,
            ..job(name, when, Runner::Model, Box::new(summaries.clone()))
        };
        vec![
            everyday("memory_expire", every(1), Box::new(Expire)),
            everyday("memory_recheck_recent", every(24), recheck(compare::Reach::Kept)),
            everyday("memory_recheck", every(7 * 24), recheck(compare::Reach::Everything)),
            job(compare::JOB, When::OnDemand, Runner::Reading, Box::new(compare::Compare)),
            // Together, so that the model's endpoint wakes less often.
            summarize(summarize::JOB, every(1)),
            summarize(summarize::MORE, When::OnDemand),
        ]
    }
}

#[async_trait]
impl EventListener for Memory {
    async fn hear(&self, app: &App, event: &DiscordEvent) -> Result<()> {
        let (messages, now) = (app.services.store.messages(), app.now());
        match event {
            DiscordEvent::Posted(message) => {
                keep_relay_out(app).await?;
                // Dobby hears of a thread by its first message, so it may have missed some.
                let threads = messages.save(vec![message.clone()], now).await?;
                compare::plan(app, threads, compare::Reach::Kept).await
            }
            DiscordEvent::Edited(message) => messages.edit(message.clone(), now).await,
            DiscordEvent::Deleted { channel, messages: gone } => {
                messages.delete(*channel, gone.clone(), now).await
            }
            DiscordEvent::ChannelDeleted { channel } => {
                messages.delete_channel(*channel, now).await
            }
            DiscordEvent::Reconnected => {
                keep_relay_out(app).await?;
                compare::plan_all(app, compare::Reach::Kept).await
            }
        }
    }
}

/// Removes messages after 90 days.
struct Expire;

#[async_trait]
impl JobHandler for Expire {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let messages = app.services.store.messages();
        let Expired { removed, unread } = messages.expire(app.now()).await?;
        if removed > 0 {
            tracing::info!(removed, "removed messages after 90 days");
        }
        if unread > 0 {
            tracing::warn!(unread, "messages reached 90 days before a summary could read them");
        }
        // After a restore nothing may have asked for this yet.
        compare::plan_unchecked(app).await
    }
}

/// Finds what no event told and no comparison after a reconnect could: Discord sends nothing from a
/// channel that Dobby can't see for a while, and its API can be away for longer. Once a week also for
/// older messages that only a summary points to.
struct Recheck(compare::Reach);

#[async_trait]
impl JobHandler for Recheck {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        compare::plan_all(app, self.0).await
    }
}
