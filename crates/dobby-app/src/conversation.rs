//! Answering what people write: DMs, mentions, and messages in a thread or flow that a feature
//! keeps open. Exactly one feature answers.

use crate::{App, Caller};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    ids::ChannelId,
    output::Message,
    ports::discord::{Destination, MessageRef, PostedMessage},
};

const UNCHECKED: &str = "Dobby couldn't check your access, so it did nothing with your message. \
                         Send it again in a few minutes.";

/// Discord's limit for the name of a thread.
const MAX_NAME_CHARS: usize = 100;

pub struct ConversationSpec {
    pub access: AccessLevel,
    pub handler: ConversationHandler,
}

pub enum ConversationHandler {
    /// Answers in what it keeps open, such as a request someone is filling in or a relay thread.
    /// Asked first, in the order of the features.
    Open(Box<dyn OpenConversation>),
    /// Answers every other DM and mention. At most one feature has it.
    Chat(Box<dyn Conversation>),
}

#[async_trait]
pub trait Conversation: Send + Sync {
    /// Runs in a task of its own and may take minutes. What it returns is posted where the message
    /// is, for everyone there to see: for a mention in a channel, in a thread on that message.
    async fn run(&self, app: &App, call: ConversationCall) -> Result<Option<Message>>;
}

#[async_trait]
pub trait OpenConversation: Conversation {
    /// Whether this message belongs to it. Asked about every message people post, so only look in
    /// the database.
    async fn owns(&self, app: &App, message: &PostedMessage) -> Result<bool>;
}

#[derive(Clone, Debug)]
pub struct ConversationCall {
    pub caller: Caller,
    pub message: PostedMessage,
}

type Found<'a> = (AccessLevel, &'a dyn Conversation);

impl App {
    /// Finds the feature this message is for, checks access and posts its answer.
    pub(crate) async fn converse(&self, message: PostedMessage) {
        let is_addressed = message.guild.is_none() || message.mentions_dobby;
        let found = self.find(&message, is_addressed).await;
        if matches!(found, Ok(None)) {
            return;
        }
        let channel = message.at.channel;
        // First of all, so that everything about this request is in one place.
        let thread = self.thread_for(&message).await;
        let result = match found {
            Ok(Some(found)) => self.run(found, message, thread).await,
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => {
                tracing::warn!(%error, "a conversation failed");
                is_addressed.then(|| Message::error(&error))
            }
        };
        let Some(answer) = answer else { return };
        if let Err(error) = self.answer_in(channel, thread, &answer).await {
            tracing::warn!(%error, "an answer could not be sent");
        }
    }

    /// Someone who mentions Dobby in a channel gets a thread on their message. `None` where they are
    /// answered as they asked: in a DM, in a thread, and if there can't be one.
    async fn thread_for(&self, message: &PostedMessage) -> Option<ChannelId> {
        if message.guild.is_none() || message.parent.is_some() || !message.mentions_dobby {
            return None;
        }
        let name = thread_name(message.author_name.expose());
        match self.services.discord.thread_on(message.at, &name).await {
            Ok(thread) => Some(thread),
            Err(error) => {
                tracing::warn!(%error, "answering in the channel, without a thread");
                None
            }
        }
    }

    /// Sends it to the thread, or to the channel if there is none or it takes no messages. Whatever may
    /// have arrived in the thread is not sent again.
    pub(crate) async fn answer_in(
        &self,
        channel: ChannelId,
        thread: Option<ChannelId>,
        message: &Message,
    ) -> Result<MessageRef> {
        let discord = &self.services.discord;
        if let Some(thread) = thread {
            match discord.send(Destination::Channel(thread), message).await {
                Err(error) if error.kind().had_no_effect() => {
                    tracing::warn!(%error, "answering in the channel, not in the thread");
                }
                sent => return sent,
            }
        }
        discord.send(Destination::Channel(channel), message).await
    }

    async fn find(&self, message: &PostedMessage, is_addressed: bool) -> Result<Option<Found<'_>>> {
        let mut found: Option<Found<'_>> = None;
        for spec in self.registry.conversations() {
            match &spec.handler {
                ConversationHandler::Open(open) => {
                    if open.owns(self, message).await? {
                        return Ok(Some((spec.access, &**open)));
                    }
                }
                ConversationHandler::Chat(chat) if is_addressed => {
                    found = Some((spec.access, &**chat));
                }
                ConversationHandler::Chat(_) => {}
            }
        }
        Ok(found)
    }

    async fn run(
        &self,
        (access, handler): Found<'_>,
        message: PostedMessage,
        thread: Option<ChannelId>,
    ) -> Result<Option<Message>> {
        let level = match self.access_level(message.author, message.author_roles.as_ref()).await {
            Ok(level) => level,
            Err(error) => {
                // Also when nobody addressed Dobby: in a relay thread, for example, the writer would
                // believe that their answer went out.
                tracing::warn!(%error, "a writer's access could not be checked");
                return Ok(Some(Message::error(&error.told(UNCHECKED))));
            }
        };
        if access > level {
            return Err(Error::new(ErrorKind::NotAllowed, "routing a message"));
        }
        let (user, channel) = (message.author, message.at.channel);
        let caller = Caller { user, level, channel, thread, guild: message.guild };
        handler.run(self, ConversationCall { caller, message }).await
    }
}

/// Without words of the question: the name stays when the question is deleted.
fn thread_name(person: &str) -> String {
    // Also marks that nobody sees, some of which turn the text around.
    let is_hidden = |letter: &char| {
        letter.is_control()
            || matches!(letter, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}')
            || matches!(letter, '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let words = person.replace(char::is_whitespace, " ");
    let person: String = words.chars().filter(|letter| !is_hidden(letter)).collect();
    let person = person.split_whitespace().collect::<Vec<_>>().join(" ");
    let person = if person.is_empty() { "a friend" } else { &person };
    format!("Dobby and {person}").chars().take(MAX_NAME_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_threads_name_is_clean_and_short() {
        for (person, name) in [
            ("Sam", "Dobby and Sam"),
            ("  Sam\n\u{202e}of  the\u{200b} club ", "Dobby and Sam of the club"),
            ("\u{200b} ", "Dobby and a friend"),
        ] {
            assert_eq!(thread_name(person), name);
        }
        assert_eq!(thread_name(&"é".repeat(200)).chars().count(), MAX_NAME_CHARS);
    }
}
