use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, MessageId, UserId},
    output::Message,
    ports::discord::{Destination, Discord, Member, MessageRef},
    visibility::{ChannelAccess, VisibleChannels},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct FakeDiscord(Shared<DiscordState>);
fake!(FakeDiscord, DiscordState);

#[derive(Default)]
pub struct DiscordState {
    pub members: BTreeMap<UserId, Member>,
    pub access: BTreeMap<(UserId, ChannelId), ChannelAccess>,
    pub closed_dms: BTreeSet<UserId>,
    /// Makes the next send fail, however many other calls come first.
    pub fail_next_send: Option<ErrorKind>,
    /// Everything sent, oldest first. An edit replaces `message`.
    pub sent: Vec<SentMessage>,
}

#[derive(Clone, Debug)]
pub struct SentMessage {
    pub to: Destination,
    pub at: MessageRef,
    pub message: Message,
    pub edits: u32,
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
            let at = MessageRef { channel, message: MessageId::new(state.sent.len() as u64 + 1) };
            state.sent.push(SentMessage { to, at, message: message.clone(), edits: 0 });
            Ok(at)
        })
    }

    async fn edit(&self, at: MessageRef, message: &Message) -> Result<()> {
        self.0.call(|state| {
            let sent = state.sent.iter_mut().find(|sent| sent.at == at);
            let sent = sent.ok_or(Error::new(ErrorKind::NotFound, "editing a message"))?;
            sent.message = message.clone();
            sent.edits += 1;
            Ok(())
        })
    }

    async fn member(&self, person: UserId) -> Result<Option<Member>> {
        self.0.call(|state| Ok(state.members.get(&person).cloned()))
    }

    async fn visible_channels(&self, person: UserId) -> Result<VisibleChannels> {
        self.0.call(|state| {
            let access = state.access.iter().filter(|((who, _), _)| *who == person);
            Ok(VisibleChannels::from_access(
                access.map(|((_, channel), access)| (*channel, *access)),
            ))
        })
    }
}
