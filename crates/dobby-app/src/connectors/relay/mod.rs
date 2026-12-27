//! Passes Instagram DMs on into Discord threads, where officers answer them. Off until an admin
//! chooses a channel.
//!
//! What outsiders write goes from Instagram to Discord and nowhere else: not to the model, not into
//! the database, not into the log.

mod answers;
mod incoming;

use crate::{
    App, Feature, HelpEntry,
    command::{CommandCall, CommandHandler, CommandSpec},
    conversation::{ConversationHandler, ConversationSpec},
    jobs::{JobHandler, JobSpec, Runner, When},
    tool::{Effect, ToolSpec},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    action::ApprovalRule,
    ids::{ChannelId, UserId},
    output::{Message, Visibility},
    ports::model::ToolDefinition,
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, Setting};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use twilight_interactions::command::{CommandModel, CreateCommand};

const SETTING: Setting<Option<RelayTo>> = Setting::new("instagram.dm_relay").logged();
const REPLY: &str = "reply_to_instagram_dm";
const ARCHIVE: &str = "instagram_dm_archive";
/// Reminders wait for the same runner, so a slow Instagram may not hold it for long. What was not
/// passed on is next time.
const TIME_LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct RelayTo {
    channel: ChannelId,
    /// Older messages are not passed on, so turning it on does not empty the inbox into Discord.
    since: Timestamp,
}

impl App {
    /// The channel that gets Instagram DMs, or `None` while the relay is off.
    pub async fn dm_relay(&self) -> Result<Option<ChannelId>> {
        let relay = self.services.store.settings().get(&SETTING).await?.flatten();
        Ok(relay.map(|relay| relay.channel))
    }

    /// Turns the relay on or off. The caller checks that `by` is an admin. Everyone who can read
    /// the channel can then read what outsiders write to the club.
    pub async fn set_dm_relay(&self, channel: Option<ChannelId>, by: UserId) -> Result<()> {
        let settings = self.services.store.settings();
        let now = self.now();
        let old = settings.get(&SETTING).await?.flatten();
        // Moving it to another channel loses nothing.
        let since = old.map_or(now, |old| old.since);
        let relay = channel.map(|channel| RelayTo { channel, since });
        settings.set(&SETTING, &relay, Some(by), now).await
    }

    /// Archives a thread shortly after it was closed: its last messages are still being written.
    async fn archive_soon(&self, thread: ChannelId) {
        let now = self.now();
        let payload = json!({"thread": thread.to_string()});
        let at = now + SignedDuration::from_mins(1);
        if let Err(error) =
            self.add_job(ARCHIVE, format!("thread:{thread}"), now, at, payload).await
        {
            tracing::warn!(%error, "a finished thread will stay open in Discord");
        }
    }
}

pub struct Relay;

impl Feature for Relay {
    fn name(&self) -> &'static str {
        "instagram_dms"
    }

    fn help(&self) -> Vec<HelpEntry> {
        vec![HelpEntry {
            usage: "/dm close",
            description: "Close an Instagram DM's thread without answering",
            access: AccessLevel::Officer,
        }]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec::new::<Dm>(AccessLevel::Officer, Visibility::Public, DmCommand)]
    }

    fn conversation(&self) -> Option<ConversationSpec> {
        // Everyone gets an answer there, if only that nothing was sent.
        let handler = ConversationHandler::Open(Box::new(answers::InThread));
        Some(ConversationSpec { access: AccessLevel::Guest, handler })
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            definition: ToolDefinition {
                name: REPLY,
                description: "Drafts the answer to an Instagram DM, only inside that DM's thread",
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "text": {"type": "string", "description": "The complete answer"},
                    },
                    "required": ["text"],
                    "additionalProperties": false,
                }),
            },
            access: AccessLevel::Officer,
            effect: Effect::Write(ApprovalRule::Requester, Box::new(answers::Reply)),
        }]
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![
            JobSpec {
                name: "instagram_dms",
                when: When::Every(Schedule::Minutes { minutes: 2 }),
                missed: MissedRun::Skip,
                max_attempts: 1,
                runner: Runner::Everyday,
                handler: Box::new(Poll),
            },
            JobSpec {
                name: ARCHIVE,
                when: When::OnDemand,
                missed: MissedRun::RunOnce,
                max_attempts: 3,
                runner: Runner::Everyday,
                handler: Box::new(Archive),
            },
        ]
    }
}

struct Poll;

#[async_trait]
impl JobHandler for Poll {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        // Also while it is off: what is stored about people still has to go.
        app.services.store.dms().tidy(app.now()).await?;
        let Some(relay) = app.services.store.settings().get(&SETTING).await?.flatten() else {
            return Ok(());
        };
        let work = tokio::time::timeout(TIME_LIMIT, incoming::pass_on(app, relay));
        work.await.unwrap_or(Err(Error::new(ErrorKind::Timeout, "passing on Instagram DMs")))
    }
}

struct Archive;

#[async_trait]
impl JobHandler for Archive {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()> {
        let id = job.payload["thread"].as_str().and_then(|id| id.parse().ok());
        let thread: ChannelId = id.ok_or(Error::internal("archiving a thread"))?;
        match app.services.discord.archive_thread(thread).await {
            // Someone deleted it.
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// Instagram DMs.
#[derive(CommandModel, CreateCommand)]
#[command(name = "dm", desc = "Instagram DMs that Dobby passed on")]
enum Dm {
    #[command(name = "close")]
    Close(Close),
}

/// Close this thread without answering.
#[derive(CommandModel, CreateCommand)]
#[command(name = "close", desc = "Close this thread without answering")]
struct Close {}

struct DmCommand;

#[async_trait]
impl CommandHandler for DmCommand {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let thread = call.caller.channel;
        let Dm::Close(Close {}) = call.options()?;
        let dms = app.services.store.dms();
        if dms.thread(thread).await?.is_none() {
            return Err(Error::new(ErrorKind::InvalidInput, "closing an Instagram thread")
                .told("Use this in the thread of an Instagram DM."));
        }
        if !dms.close_thread(thread, None, app.now()).await? {
            return Ok(Message::new("This conversation is already closed."));
        }
        app.archive_soon(thread).await;
        Ok(Message::new("Closed without an answer. If they write again, Dobby opens a new thread."))
    }
}
