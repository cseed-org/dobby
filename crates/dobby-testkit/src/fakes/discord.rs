use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, MessageId, RoleId, UserId},
    output::{File, Message},
    ports::discord::{
        Attachment, ChannelInfo, ChannelPlace, Destination, Discord, Member, MessageRange,
        MessageRef, PostedMessage, RoleInfo, ThreadInfo,
    },
    visibility::{ChannelAccess, VisibleChannels},
};
use jiff::Timestamp;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Barrier;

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
    /// Those of them that Dobby started.
    pub dobbys_threads: BTreeSet<ChannelId>,
    /// Of the threads on a message.
    pub thread_names: BTreeMap<ChannelId, String>,
    /// Makes the next thread on a message fail.
    pub fail_next_thread: Option<ErrorKind>,
    /// Channels and threads where Dobby may not write.
    pub unwritable: BTreeSet<ChannelId>,
    /// Where Dobby lacks the permission to read the history. As Discord itself answers, a page is then
    /// empty, and only asking for one message is refused. The real client refuses the page too, but
    /// nobody should delete anything on the strength of that.
    pub no_history: BTreeSet<ChannelId>,
    /// Pages come empty, though each message is still there when asked for alone.
    pub empty_pages: bool,
    /// Pages have only their last message, though the others are still there too.
    pub pages_with_gaps: bool,
    /// Discord doesn't find these when their messages are asked for, whatever it lists.
    pub not_found: BTreeSet<ChannelId>,
    /// Dobby lacks the permission to read what people write: every text comes empty.
    pub no_texts: bool,
    /// Makes the next send fail, however many other calls come first.
    pub fail_next_send: Option<ErrorKind>,
    /// Makes the next read of one message fail.
    pub fail_next_read: Option<ErrorKind>,
    /// After this many more sends, one arrives and never answers: Dobby stops while it is sending.
    pub hang_after: Option<usize>,
    /// Makes the next send meet the test here twice, when its first part has arrived: then, and before the
    /// others follow.
    pub hold_next_send: Option<Arc<Barrier>>,
    /// Makes the next read of one message meet the test here twice: when Discord has made its answer,
    /// and before the answer arrives.
    pub hold_next_read: Option<Arc<Barrier>>,
    /// The same for the next download.
    pub hold_next_download: Option<Arc<Barrier>>,
    /// The same for the next edit: before it arrives, twice.
    pub hold_next_edit: Option<Arc<Barrier>>,
    /// Makes the next lookup of a member this slow.
    pub next_member_takes: Option<Duration>,
    /// Once this many members were looked up, every further lookup fails.
    pub member_lookups_left: Option<usize>,
    /// Every page of messages that Dobby asked for.
    pub pages: Vec<(ChannelId, MessageRange)>,
    /// Channels and threads whose history Dobby may not read.
    pub unreadable: BTreeSet<ChannelId>,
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

/// Where the fake keeps a file that Dobby sent.
fn address(at: MessageRef, file: &File) -> String {
    format!("https://cdn.discordapp.com/attachments/{}/{}/{}", at.channel, at.message, file.name())
}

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
            is_system: false,
            in_dobbys_thread: false,
            mentions_dobby: false,
            reply_to: None,
            sent_at: Timestamp::UNIX_EPOCH,
            edited_at: (sent.edits > 0).then_some(Timestamp::UNIX_EPOCH),
            content: sent.message.text().into(),
            attachments: sent
                .message
                .files()
                .iter()
                .map(|file| Attachment {
                    name: file.name().into(),
                    url: address(sent.at, file).into(),
                    content_type: None,
                    bytes: file.bytes().len() as u64,
                })
                .collect(),
        });
        let mut all: Vec<_> = self.posted.iter().cloned().chain(own).collect();
        all.retain(|message| message.at.channel == channel);
        let in_dobbys_thread = self.dobbys_threads.contains(&channel);
        all.iter_mut().for_each(|message| message.in_dobbys_thread = in_dobbys_thread);
        if self.no_texts {
            all.iter_mut().for_each(|message| message.content = "".into());
        }
        all.sort_by_key(|message| message.at.message);
        all
    }

    /// A thread follows its channel, unless the test gave it rules of its own.
    fn rules_of(&self, place: ChannelId) -> ChannelId {
        match self.threads.get(&place) {
            Some((parent, _)) if !self.access.keys().any(|(_, known)| *known == place) => *parent,
            _ => place,
        }
    }

    fn readable(&self, person: UserId, among: &[ChannelPlace]) -> VisibleChannels {
        VisibleChannels::from_access(among.iter().filter_map(|place| {
            let rules = self.rules_of(place.id);
            self.access.get(&(person, rules)).map(|access| (place.id, *access))
        }))
    }
}

/// One message that Dobby sent.
fn arrive(
    state: &mut DiscordState,
    to: Destination,
    channel: ChannelId,
    message: Message,
) -> MessageRef {
    // As on Discord, a later message has a higher ID.
    let known =
        state.posted.iter().map(|message| message.at).chain(state.sent.iter().map(|it| it.at));
    let last = known.map(|at| at.message.get()).max().unwrap_or(0);
    let at = MessageRef { channel, message: MessageId::new(FIRST_SENT.max(last + 1)) };
    for file in message.files() {
        state.files.insert(address(at, file), file.bytes().to_vec());
    }
    state.sent.push(SentMessage { to, at, message, edits: 0 });
    at
}

#[async_trait]
impl Discord for FakeDiscord {
    async fn send(&self, to: Destination, message: &Message) -> Result<MessageRef> {
        let mut parts = message.split().into_iter();
        let sent = self.0.call(|state| {
            if let Some(kind) = state.fail_next_send.take() {
                return Err(Error::new(kind, "a fake that was told to fail"));
            }
            let channel = match to {
                Destination::Person(person) if state.closed_dms.contains(&person) => {
                    return Err(Error::new(ErrorKind::Unreachable, "sending a DM"));
                }
                // A DM's channel has its own ID; the fake uses the person's.
                Destination::Person(person) => ChannelId::new(person.get()),
                Destination::Channel(channel) if state.unwritable.contains(&channel) => {
                    return Err(Error::new(ErrorKind::NotAllowed, "sending a message"));
                }
                Destination::Channel(channel) => channel,
            };
            let nothing = MessageRef { channel, message: MessageId::new(0) };
            let last = parts.next().map_or(nothing, |part| arrive(state, to, channel, part));
            let hangs = state.hang_after == Some(0);
            state.hang_after = state.hang_after.and_then(|left| left.checked_sub(1));
            Ok((last, hangs, state.hold_next_send.take()))
        });
        let (mut last, hangs, hold) = sent?;
        if let Some(hold) = hold {
            hold.wait().await;
            hold.wait().await;
        }
        for part in parts {
            // Each part is a request of its own, so other messages can arrive in between.
            tokio::task::yield_now().await;
            last = self.edit(|state| arrive(state, to, last.channel, part));
        }
        if hangs { std::future::pending().await } else { Ok(last) }
    }

    async fn edit(&self, at: MessageRef, message: &Message) -> Result<()> {
        let hold = self.edit(|state| state.hold_next_edit.take());
        if let Some(hold) = hold {
            hold.wait().await;
            hold.wait().await;
        }
        self.0.call(|state| {
            if message.split().len() > 1 {
                return Err(Error::new(ErrorKind::InvalidInput, "editing a message"));
            }
            let sent = state.sent.iter_mut().find(|sent| sent.at == at);
            let sent = sent.ok_or(Error::new(ErrorKind::NotFound, "editing a message"))?;
            // The files of the old message stay.
            let files = sent.message.files().to_vec();
            sent.message = files.into_iter().fold(message.clone(), Message::file);
            sent.edits += 1;
            Ok(())
        })
    }

    async fn member(&self, person: UserId) -> Result<Option<Member>> {
        let (pause, member) = self.0.call(|state| {
            if let Some(left) = &mut state.member_lookups_left {
                *left = left
                    .checked_sub(1)
                    .ok_or(Error::new(ErrorKind::Unavailable, "a fake that was told to fail"))?;
            }
            Ok((state.next_member_takes.take(), state.members.get(&person).cloned()))
        })?;
        if let Some(pause) = pause {
            tokio::time::sleep(pause).await;
        }
        Ok(member)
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
            let audience = state.rules_of(audience);
            let viewers = state
                .access
                .iter()
                .filter(|((_, channel), access)| *channel == audience && access.view_channel);
            let viewers: Vec<_> = viewers.map(|((person, _), _)| *person).collect();
            let seen_by_all = |place: &&ChannelPlace| {
                let can_see = |person: &UserId| state.readable(*person, &[**place]);
                !viewers.is_empty() && viewers.iter().all(|person| !can_see(person).is_empty())
            };
            let shared: Vec<_> = among.iter().filter(seen_by_all).copied().collect();
            // What all viewers can read, any one of them can.
            let one = viewers.first().map(|person| state.readable(*person, &shared));
            Ok(one.unwrap_or_default())
        })
    }

    /// A role can read what everyone who has it can. A thread with rules of its own is a private one.
    async fn roles_can_read(&self, channel: ChannelId, roles: &BTreeSet<RoleId>) -> Result<bool> {
        self.0.call(|state| {
            let is_private =
                state.threads.contains_key(&channel) && state.rules_of(channel) == channel;
            let place = ChannelPlace { id: channel, parent: None };
            let can_read = |role: &RoleId| {
                let mut with =
                    state.members.values().filter(|it| it.roles.contains(role)).peekable();
                with.peek().is_some()
                    && with.all(|member| !state.readable(member.user, &[place]).is_empty())
            };
            Ok(!is_private && !roles.is_empty() && roles.iter().all(can_read))
        })
    }

    async fn seen_only_by(&self, channel: ChannelId, roles: &BTreeSet<RoleId>) -> Result<bool> {
        self.0.call(|state| {
            let only = |channel: ChannelId| {
                let sees = |((_, id), access): &(&(UserId, ChannelId), &ChannelAccess)| {
                    *id == channel && access.view_channel
                };
                let mut viewers = state.access.iter().filter(sees).peekable();
                // Of a channel that nobody is known to see, nothing is certain.
                viewers.peek().is_some()
                    && viewers.all(|((person, _), _)| {
                        let member = state.members.get(person);
                        member.is_some_and(|member| !member.roles.is_disjoint(roles))
                    })
            };
            // A private thread has rules of its own: its members.
            let parent = state.threads.get(&channel).map(|(parent, _)| *parent);
            Ok(only(state.rules_of(channel)) && parent.is_none_or(only))
        })
    }

    /// Knows only channels that a test listed, gave someone access to, or where something was sent.
    async fn can_write(&self, channel: ChannelId) -> Result<bool> {
        self.0.call(|state| {
            let is_known = state.channels.iter().any(|known| known.id == channel)
                || state.access.keys().any(|(_, known)| *known == channel)
                || state.sent.iter().any(|sent| sent.at.channel == channel);
            let is_closed =
                state.unwritable.contains(&channel) || state.no_history.contains(&channel);
            Ok(is_known && !is_closed)
        })
    }

    async fn message(&self, at: MessageRef) -> Result<Option<PostedMessage>> {
        let (hold, answer) = self.0.call(|state| {
            if let Some(kind) = state.fail_next_read.take() {
                return Err(Error::new(kind, "a fake that was told to fail"));
            }
            let is_refused = [&state.unreadable, &state.no_history];
            if is_refused.iter().any(|channels| channels.contains(&at.channel)) {
                return Err(Error::new(ErrorKind::NotAllowed, "reading a message"));
            }
            let found = state.history(at.channel).into_iter().find(|message| message.at == at);
            Ok((state.hold_next_read.take(), found))
        })?;
        if let Some(hold) = hold {
            hold.wait().await;
            hold.wait().await;
        }
        Ok(answer)
    }

    async fn messages(
        &self,
        channel: ChannelId,
        range: MessageRange,
    ) -> Result<Vec<PostedMessage>> {
        self.0.call(|state| {
            state.pages.push((channel, range));
            if state.unreadable.contains(&channel) {
                return Err(Error::new(ErrorKind::NotAllowed, "reading a channel's messages"));
            }
            if state.not_found.contains(&channel) {
                return Err(Error::new(ErrorKind::NotFound, "reading messages"));
            }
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
            let most = if state.pages_with_gaps { 1 } else { 100 };
            Ok(found.split_off(found.len().saturating_sub(most)))
        })
    }

    async fn download(&self, file: &Attachment, max_bytes: u64) -> Result<Vec<u8>> {
        if let Some(hold) = self.edit(|state| state.hold_next_download.take()) {
            hold.wait().await;
            hold.wait().await;
        }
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

    async fn threads(&self, channel: ChannelId, since: Timestamp) -> Result<Vec<ThreadInfo>> {
        self.0.call(|state| {
            let here = state.threads.iter().filter(|(_, (parent, archived))| {
                *parent == channel && archived.is_none_or(|at| at >= since)
            });
            let info = |id: &ChannelId| ThreadInfo {
                place: ChannelPlace { id: *id, parent: Some(channel) },
                is_dobbys: state.dobbys_threads.contains(id),
            };
            Ok(here.map(|(id, _)| info(id)).collect())
        })
    }

    async fn roles(&self) -> Result<Vec<RoleInfo>> {
        self.0.call(|state| Ok(state.roles.clone()))
    }

    async fn create_thread(&self, channel: ChannelId, _: &str) -> Result<ChannelId> {
        self.0.call(|state| {
            let id = ChannelId::new(FIRST_SENT + state.threads.len() as u64);
            state.threads.insert(id, (channel, None));
            state.dobbys_threads.insert(id);
            Ok(id)
        })
    }

    async fn thread_on(&self, message: MessageRef, name: &str) -> Result<ChannelId> {
        self.0.call(|state| {
            let failed = |kind| Error::new(kind, "starting a thread on a message");
            if let Some(kind) = state.fail_next_thread.take() {
                return Err(failed(kind));
            }
            if !state.history(message.channel).iter().any(|known| known.at == message) {
                return Err(failed(ErrorKind::NotFound));
            }
            // As on Discord, it has the message's ID.
            let id = ChannelId::new(message.message.get());
            if let Entry::Vacant(new) = state.threads.entry(id) {
                new.insert((message.channel, None));
                state.dobbys_threads.insert(id);
            }
            state.thread_names.entry(id).or_insert_with(|| name.into());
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
