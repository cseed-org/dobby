use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, MessageId, UserId},
    output::Message,
    ports::discord::{
        Attachment, ChannelInfo, ChannelPlace, Destination, Discord, Member, MessageRange,
        MessageRef, PostedMessage, RoleInfo,
    },
    visibility::{ChannelAccess, VisibleChannels},
};
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct FakeDiscord(Shared<DiscordState>);
fake!(FakeDiscord, DiscordState);

#[derive(Default)]
pub struct DiscordState {
    pub members: BTreeMap<UserId, Member>,
    pub access: BTreeMap<(UserId, ChannelId), ChannelAccess>,
    pub closed_dms: BTreeSet<UserId>,
    pub channels: Vec<ChannelInfo>,
    pub roles: Vec<RoleInfo>,
    /// What people posted. What Dobby sent is in `sent`.
    pub posted: Vec<PostedMessage>,
    /// By address.
    pub files: BTreeMap<String, Vec<u8>>,
    /// With their channel, and since when they are archived. Those that Dobby archives are archived
    /// later than any other.
    pub threads: BTreeMap<ChannelId, (ChannelId, Option<Timestamp>)>,
    /// Where Dobby lacks the permission to read the history. As in Discord, a page is then empty, and
    /// only asking for one message is refused.
    pub no_history: BTreeSet<ChannelId>,
    /// Pages come empty, though each message is still there when asked for alone.
    pub empty_pages: bool,
    /// Dobby lacks the permission to read what people write: every text comes empty.
    pub no_texts: bool,
    /// Makes the next send fail, however many other calls come first.
    pub fail_next_send: Option<ErrorKind>,
    /// Once this many members were looked up, every further lookup fails.
    pub member_lookups_left: Option<usize>,
    /// Everything sent, oldest first; a long message is several. An edit replaces `message`.
    pub sent: Vec<SentMessage>,
}

#[derive(Clone, Debug)]
pub struct SentMessage {
    pub to: Destination,
    pub at: MessageRef,
    pub message: Message,
    pub edits: u32,
}

/// Dobby's own account on the fake.
const DOBBY: UserId = UserId::new(999);
/// Of Dobby's first message. Use smaller ones for what people post.
const FIRST_SENT: u64 = 1_000_000;

impl DiscordState {
    /// A channel's messages, oldest first, with Dobby's own.
    fn history(&self, channel: ChannelId) -> Vec<PostedMessage> {
        let own = self.sent.iter().map(|sent| PostedMessage {
            at: sent.at,
            guild: None,
            parent: None,
            author: DOBBY,
            author_name: "Dobby".into(),
            author_roles: None,
            author_is_bot: true,
            mentions_dobby: false,
            reply_to: None,
            sent_at: Timestamp::UNIX_EPOCH,
            edited_at: (sent.edits > 0).then_some(Timestamp::UNIX_EPOCH),
            content: sent.message.text().into(),
            attachments: vec![],
        });
        let mut all: Vec<_> = self.posted.iter().cloned().chain(own).collect();
        all.retain(|message| message.at.channel == channel);
        if self.no_texts {
            all.iter_mut().for_each(|message| message.content = "".into());
        }
        all.sort_by_key(|message| message.at.message);
        all
    }

    fn readable(&self, person: UserId, among: &[ChannelPlace]) -> VisibleChannels {
        VisibleChannels::from_access(among.iter().filter_map(|place| {
            self.access.get(&(person, place.id)).map(|access| (place.id, *access))
        }))
    }
}

#[async_trait]
impl Discord for FakeDiscord {
    async fn send(&self, to: Destination, message: &Message) -> Result<MessageRef> {
        self.0.call(|state| {
            if let Some(kind) = state.fail_next_send.take() {
                return Err(Error::new(kind, "a fake that was told to fail"));
            }
            let channel = match to {
                Destination::Person(person) if state.closed_dms.contains(&person) => {
                    return Err(Error::new(ErrorKind::Unreachable, "sending a DM"));
                }
                // A DM's channel has its own ID; the fake uses the person's.
                Destination::Person(person) => ChannelId::new(person.get()),
                Destination::Channel(channel) => channel,
            };
            let mut last = MessageRef { channel, message: MessageId::new(0) };
            for message in message.split() {
                last.message = MessageId::new(FIRST_SENT + state.sent.len() as u64);
                state.sent.push(SentMessage { to, at: last, message, edits: 0 });
            }
            Ok(last)
        })
    }

    async fn edit(&self, at: MessageRef, message: &Message) -> Result<()> {
        self.0.call(|state| {
            if message.split().len() > 1 {
                return Err(Error::new(ErrorKind::InvalidInput, "editing a message"));
            }
            let sent = state.sent.iter_mut().find(|sent| sent.at == at);
            let sent = sent.ok_or(Error::new(ErrorKind::NotFound, "editing a message"))?;
            sent.message = message.clone();
            sent.edits += 1;
            Ok(())
        })
    }

    async fn member(&self, person: UserId) -> Result<Option<Member>> {
        self.0.call(|state| {
            if let Some(left) = &mut state.member_lookups_left {
                *left = left
                    .checked_sub(1)
                    .ok_or(Error::new(ErrorKind::Unavailable, "a fake that was told to fail"))?;
            }
            Ok(state.members.get(&person).cloned())
        })
    }

    async fn visible_channels(
        &self,
        person: UserId,
        among: &[ChannelPlace],
    ) -> Result<VisibleChannels> {
        self.0.call(|state| Ok(state.readable(person, among)))
    }

    async fn visible_to_all_of(
        &self,
        audience: ChannelId,
        among: &[ChannelPlace],
    ) -> Result<VisibleChannels> {
        self.0.call(|state| {
            let readers = state
                .access
                .iter()
                .filter(|((_, channel), access)| *channel == audience && access.can_read());
            let readers: Vec<_> = readers.map(|((person, _), _)| *person).collect();
            let seen_by_all = |place: &&ChannelPlace| {
                let can_see = |person: &UserId| state.readable(*person, &[**place]);
                !readers.is_empty() && readers.iter().all(|person| !can_see(person).is_empty())
            };
            let shared: Vec<_> = among.iter().filter(seen_by_all).copied().collect();
            // What all readers can see, any one of them can.
            let one = readers.first().map(|person| state.readable(*person, &shared));
            Ok(one.unwrap_or_default())
        })
    }

    async fn message(&self, at: MessageRef) -> Result<Option<PostedMessage>> {
        self.0.call(|state| {
            if state.no_history.contains(&at.channel) {
                return Err(Error::new(ErrorKind::NotAllowed, "reading a message"));
            }
            Ok(state.history(at.channel).into_iter().find(|message| message.at == at))
        })
    }

    async fn messages(
        &self,
        channel: ChannelId,
        range: MessageRange,
    ) -> Result<Vec<PostedMessage>> {
        self.0.call(|state| {
            let mut found = state.history(channel);
            if state.empty_pages || state.no_history.contains(&channel) {
                found.clear();
            }
            match range {
                MessageRange::Latest => {}
                MessageRange::Before(id) => found.retain(|message| message.at.message < id),
                MessageRange::After(id) => {
                    found.retain(|message| message.at.message > id);
                    found.truncate(100);
                }
            }
            Ok(found.split_off(found.len().saturating_sub(100)))
        })
    }

    async fn download(&self, file: &Attachment, max_bytes: u64) -> Result<Vec<u8>> {
        self.0.call(|state| {
            let failed = |kind| Error::new(kind, "downloading a file");
            let bytes = state.files.get(file.url.expose()).ok_or(failed(ErrorKind::NotFound))?;
            if bytes.len() as u64 > max_bytes {
                return Err(failed(ErrorKind::InvalidInput));
            }
            Ok(bytes.clone())
        })
    }

    async fn channels(&self) -> Result<Vec<ChannelInfo>> {
        self.0.call(|state| Ok(state.channels.clone()))
    }

    async fn threads(&self, channel: ChannelId, since: Timestamp) -> Result<Vec<ChannelPlace>> {
        self.0.call(|state| {
            let here = state.threads.iter().filter(|(_, (parent, archived))| {
                *parent == channel && archived.is_none_or(|at| at >= since)
            });
            Ok(here.map(|(id, _)| ChannelPlace { id: *id, parent: Some(channel) }).collect())
        })
    }

    async fn roles(&self) -> Result<Vec<RoleInfo>> {
        self.0.call(|state| Ok(state.roles.clone()))
    }

    async fn create_thread(&self, channel: ChannelId, _: &str) -> Result<ChannelId> {
        self.0.call(|state| {
            let id = ChannelId::new(FIRST_SENT + state.threads.len() as u64);
            state.threads.insert(id, (channel, None));
            Ok(id)
        })
    }

    async fn archive_thread(&self, thread: ChannelId) -> Result<()> {
        self.0.call(|state| {
            let known = state.threads.get_mut(&thread);
            known.ok_or(Error::new(ErrorKind::NotFound, "archiving a thread"))?.1 =
                Some(Timestamp::MAX);
            Ok(())
        })
    }
}
