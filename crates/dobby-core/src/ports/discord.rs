use crate::{
    Result, Sensitive,
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    output::Message,
    visibility::VisibleChannels,
};
use async_trait::async_trait;
use jiff::Timestamp;
use std::collections::BTreeSet;

#[async_trait]
pub trait Discord: Send + Sync {
    /// Sends one message. A person whose DMs are closed is `ErrorKind::Unreachable`.
    async fn send(&self, to: Destination, message: &Message) -> Result<MessageRef>;

    async fn edit(&self, at: MessageRef, message: &Message) -> Result<()>;

    /// The person's current membership, or `None` if they are not in the server.
    async fn member(&self, person: UserId) -> Result<Option<Member>>;

    /// The channels and threads the person can read now, asked for afresh each time.
    async fn visible_channels(&self, person: UserId) -> Result<VisibleChannels>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Channel(ChannelId),
    /// A DM. Only about the person's own reminders, requests and onboarding.
    Person(UserId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MessageRef {
    pub channel: ChannelId,
    pub message: MessageId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub user: UserId,
    pub display_name: Sensitive,
    pub roles: BTreeSet<RoleId>,
}

/// What Dobby hears from Discord. Features that listen get every event and pick theirs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscordEvent {
    Posted(PostedMessage),
    Edited(PostedMessage),
    /// One or many. Handlers hide what came from them at once.
    Deleted {
        channel: ChannelId,
        messages: Vec<MessageId>,
    },
    ChannelDeleted {
        channel: ChannelId,
    },
    /// Events may have been missed: compare what is stored with Discord.
    Reconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostedMessage {
    pub at: MessageRef,
    /// `None` in a DM.
    pub guild: Option<GuildId>,
    /// The channel a thread belongs to.
    pub parent: Option<ChannelId>,
    pub author: UserId,
    pub author_is_bot: bool,
    pub mentions_dobby: bool,
    pub reply_to: Option<MessageId>,
    pub sent_at: Timestamp,
    pub content: Sensitive,
}
