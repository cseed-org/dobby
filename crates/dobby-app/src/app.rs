use crate::{
    Registry,
    agent::{Commands, Questions},
    dashboard::Checks,
    events::Turn,
    jobs::{Answer, Answering},
    meetings::recording::Recorder,
};
use dobby_core::{
    Error, ErrorKind, Result,
    access::{AccessLevel, AccessPolicy},
    clock::Clock,
    ids::{ChannelId, GuildId, RoleId, UserId},
    output::Message,
    ports::{
        Connectors, Dashboard, Discord, MeetingNotes, Model, Transcriber,
        discord::{Destination, MessageRef},
    },
    redaction::Redactor,
};
use dobby_store::{Setting, Store};
use jiff::{Timestamp, tz::TimeZone};
use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::AtomicUsize},
};
use tokio_util::task::TaskTracker;

/// Which Discord roles give which access.
pub const ACCESS_POLICY: Setting<AccessPolicy> = Setting::new("access_policy").logged();

/// The club's time zone, for due dates, quiet hours and everything else that is local. Read it with
/// [`App::time_zone`]. The dashboard gives it, or an admin on Dobby's page. Change it only with `DigestPlan::changes_for_zone`, which moves the digest too.
pub const TIME_ZONE: Setting<String> = Setting::new("time_zone").logged();
pub const DEFAULT_TIME_ZONE: &str = "America/Los_Angeles";

/// The world outside the features. Tests put fakes and a temporary database here.
#[derive(Clone)]
pub struct Services {
    pub store: Store,
    pub clock: Arc<dyn Clock>,
    pub redactor: Arc<dyn Redactor>,
    pub discord: Arc<dyn Discord>,
    pub model: Arc<dyn Model>,
    pub dashboard: Arc<dyn Dashboard>,
    pub connectors: Arc<dyn Connectors>,
    pub transcriber: Arc<dyn Transcriber>,
    pub meeting_notes: Arc<dyn MeetingNotes>,
}

/// What every handler gets. A clone is the same app, for work that goes on in a task of its own.
#[derive(Clone)]
pub struct App {
    pub services: Services,
    pub registry: Arc<Registry>,
    /// Answers and approved actions that are under way. Dobby waits for them a moment when it stops.
    pub tasks: TaskTracker,
    pub(crate) turn: Arc<Turn>,
    /// How many [`Hiding`](crate::events::Hiding) exist.
    pub(crate) hiding: Arc<AtomicUsize>,
    pub(crate) answering: Arc<Answering>,
    /// Held while a card is sent, so that the parts of two cards never mix.
    pub(crate) sending_card: Arc<tokio::sync::Mutex<()>>,
    /// How much was asked, in chat and with `/ask` together.
    pub(crate) questions: Arc<Questions>,
    /// How many commands were used.
    pub(crate) commands: Arc<Commands>,
    /// The recording that is under way.
    pub(crate) recorder: Arc<Recorder>,
    /// Whether Dobby's parts work.
    pub checks: Arc<Checks>,
}

/// What others see in the channel, whatever the DM says.
pub(crate) const SENT_A_DM: &str = "I sent you a DM.";

/// Who is asking, and from where. Code fills it in from Discord; the model never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller {
    pub user: UserId,
    pub level: AccessLevel,
    /// Where they asked, by which everything that depends on the place is judged.
    pub channel: ChannelId,
    /// The thread that Dobby answers in, if it hangs on their message in `channel`.
    pub thread: Option<ChannelId>,
    /// If `channel` is itself a thread, the channel it belongs to, as Discord said.
    pub parent: Option<ChannelId>,
    /// `None` in a DM.
    pub guild: Option<GuildId>,
}

impl Caller {
    /// Where the answer goes. The same people read it there as in `channel`.
    pub fn answered_in(&self) -> ChannelId {
        self.thread.unwrap_or(self.channel)
    }
}

impl App {
    pub fn new(services: Services, registry: Registry) -> Self {
        Self {
            services,
            registry: Arc::new(registry),
            tasks: TaskTracker::new(),
            turn: Arc::default(),
            hiding: Arc::default(),
            answering: Arc::default(),
            sending_card: Arc::default(),
            questions: Arc::default(),
            commands: Arc::default(),
            recorder: Arc::default(),
            checks: Arc::default(),
        }
    }

    /// Counts a command, button or form as unanswered until the result is dropped. The connection calls
    /// this when one arrives.
    pub fn begin_answer(&self) -> Answer {
        self.answering.begin_request()
    }

    pub fn now(&self) -> Timestamp {
        self.services.clock.now()
    }

    pub async fn time_zone(&self) -> Result<TimeZone> {
        let name = self.services.store.settings().get(&TIME_ZONE).await?;
        TimeZone::get(name.as_deref().unwrap_or(DEFAULT_TIME_ZONE))
            .map_err(|error| Error::internal("reading the club's time zone").caused_by(error))
    }

    /// Whether everyone who sees this channel certainly is at least an officer, for a message that only
    /// officers may read. In doubt no. Ask right before each message: roles and channels change.
    pub async fn only_officers_see(&self, channel: ChannelId) -> Result<bool> {
        let policy = self.services.store.settings().get(&ACCESS_POLICY).await?.unwrap_or_default();
        self.services.discord.seen_only_by(channel, &policy.officers()).await
    }

    /// Whether Dobby can post in a channel of the server, also files, and read it again later. For a
    /// page where someone chooses a channel. It may change afterwards.
    pub async fn can_write_in(&self, channel: ChannelId) -> Result<bool> {
        self.services.discord.can_write(channel).await
    }

    /// The person's level now. Pass the roles if Discord just sent them, as it does with a command
    /// used in the server; otherwise they are looked up. Someone who left is a guest.
    pub async fn access_level(
        &self,
        user: UserId,
        roles: Option<&BTreeSet<RoleId>>,
    ) -> Result<AccessLevel> {
        let policy = self.services.store.settings().get(&ACCESS_POLICY).await?.unwrap_or_default();
        if let Some(roles) = roles {
            return Ok(policy.level(roles));
        }
        let member = self.services.discord.member(user).await?;
        Ok(member.map_or(AccessLevel::Guest, |member| policy.level(&member.roles)))
    }

    /// Continues in a DM what someone began in the server and others there should not read. Returns
    /// what to answer in the place where they asked: a DM itself gets the message.
    pub async fn answer_in_dm(&self, caller: Caller, message: Message) -> Result<Message> {
        if caller.guild.is_none() {
            return Ok(message);
        }
        self.send_dm(caller, &message).await?;
        Ok(Message::new(SENT_A_DM))
    }

    /// Only to the person who is asking now.
    pub(crate) async fn send_dm(&self, caller: Caller, message: &Message) -> Result<MessageRef> {
        let sent = self.services.discord.send(Destination::Person(caller.user), message).await;
        sent.map_err(|error| match error.kind() {
            ErrorKind::Unreachable => error
                .told("Dobby couldn't send you a DM. Allow DMs from this server, then ask again."),
            _ => error,
        })
    }
}
