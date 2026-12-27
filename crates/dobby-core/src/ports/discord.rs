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
    /// Sends a message; a long one as several, in order. Returns where the last one is, which has
    /// the buttons. A person whose DMs are closed is `ErrorKind::Unreachable`.
    async fn send(&self, to: Destination, message: &Message) -> Result<MessageRef>;

    /// Replaces a message. One that does not fit in a single message is `ErrorKind::InvalidInput`.
    async fn edit(&self, at: MessageRef, message: &Message) -> Result<()>;

    /// The person's current membership, or `None` if they are not in the server.
    async fn member(&self, person: UserId) -> Result<Option<Member>>;

    /// Which of these the person can read now, asked for afresh each time. A place whose kind or
    /// permissions Discord does not tell is left out.
    async fn visible_channels(
        &self,
        person: UserId,
        among: &[ChannelPlace],
    ) -> Result<VisibleChannels>;

    /// Which of these everyone who sees `audience` can read, for a message that is posted there.
    /// Someone sees its new messages even if they may not read its history, so without such a rule
    /// for everyone not even `audience` itself is certain. The same rules and caution as [`visible_channels`](Self::visible_channels).
    async fn visible_to_all_of(
        &self,
        audience: ChannelId,
        among: &[ChannelPlace],
    ) -> Result<VisibleChannels>;

    /// Whether every person who sees the channel certainly has one of these roles. The owner and
    /// administrators see every channel, so they count too; bots don't. A public thread has the readers of its
    /// channel. For a private one, its members must have such a role too. In doubt the answer is no.
    async fn seen_only_by(&self, channel: ChannelId, roles: &BTreeSet<RoleId>) -> Result<bool>;

    /// Whether each of these roles is enough by itself to read the channel, or the public thread. Never for a
    /// private thread, and not without any role. In doubt the answer is no.
    async fn roles_can_read(&self, channel: ChannelId, roles: &BTreeSet<RoleId>) -> Result<bool>;

    /// Whether Dobby may send messages and files in this channel now, and read them again. Not for
    /// threads. No if there is no such channel, or if it holds no messages, as a category.
    async fn can_write(&self, channel: ChannelId) -> Result<bool>;

    /// The message as it is now, or `None` if it is gone.
    async fn message(&self, at: MessageRef) -> Result<Option<PostedMessage>>;

    /// At most 100 messages of a channel or thread, oldest first, with those that Discord made.
    /// `NotAllowed` if Dobby may not read them, so an empty list means that there are none.
    async fn messages(&self, channel: ChannelId, range: MessageRange)
    -> Result<Vec<PostedMessage>>;

    /// The file's bytes. A file of more than `max_bytes` is `ErrorKind::InvalidInput`.
    async fn download(&self, file: &Attachment, max_bytes: u64) -> Result<Vec<u8>>;

    /// The server's channels, without its threads.
    async fn channels(&self) -> Result<Vec<ChannelInfo>>;

    /// The channel's threads that Dobby can see: all open ones, and those archived since then.
    async fn threads(&self, channel: ChannelId, since: Timestamp) -> Result<Vec<ThreadInfo>>;

    async fn roles(&self) -> Result<Vec<RoleInfo>>;

    /// Starts a thread that everyone who sees the channel can see.
    async fn create_thread(&self, channel: ChannelId, name: &str) -> Result<ChannelId>;

    /// The thread on this message: the one it has, or a new one with this name that everyone who sees
    /// the channel can see. Asking again makes no second one. An error if there can be none, such as in
    /// a thread or without the permission.
    async fn thread_on(&self, message: MessageRef, name: &str) -> Result<ChannelId>;

    async fn archive_thread(&self, thread: ChannelId) -> Result<()>;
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

/// A channel or thread to check, as Dobby remembers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChannelPlace {
    pub id: ChannelId,
    /// The channel a thread belongs to.
    pub parent: Option<ChannelId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadInfo {
    pub place: ChannelPlace,
    /// Dobby started it, for example for an answer. Discord tells who did.
    pub is_dobbys: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageRange {
    Latest,
    Before(MessageId),
    After(MessageId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelInfo {
    pub id: ChannelId,
    pub name: Sensitive,
    /// The category it is under.
    pub category: Option<Sensitive>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleInfo {
    pub id: RoleId,
    pub name: Sensitive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub user: UserId,
    pub display_name: Sensitive,
    pub roles: BTreeSet<RoleId>,
}

/// What Dobby hears from Discord.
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
    /// Events may have been missed: compare what is stored with Discord. Also comes after each
    /// start, when a change could not be stored, and when a feature could not handle a new message.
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
    pub author_name: Sensitive,
    /// `None` when Discord does not send them: in a DM, and for a message read later.
    pub author_roles: Option<BTreeSet<RoleId>>,
    pub author_is_bot: bool,
    /// Discord made it, such as "Sam joined the server", though it names a person as the author. Don't
    /// remember it as something they wrote.
    pub is_system: bool,
    /// Dobby started the thread it is in. Such threads are not remembered.
    pub in_dobbys_thread: bool,
    pub mentions_dobby: bool,
    pub reply_to: Option<MessageId>,
    pub sent_at: Timestamp,
    pub edited_at: Option<Timestamp>,
    pub content: Sensitive,
    pub attachments: Vec<Attachment>,
}

/// A file on Discord. Its address works for a limited time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub name: Sensitive,
    pub url: Sensitive,
    /// What the uploader's program said. Check the bytes before trusting it.
    pub content_type: Option<String>,
    pub bytes: u64,
}
