//! Answering what people write: DMs, mentions, and messages in a thread or flow that a feature
//! keeps open. Exactly one feature answers.

use crate::{App, Caller};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    output::Message,
    ports::discord::{Destination, PostedMessage},
};

const UNCHECKED: &str = "Dobby couldn't check your access, so it did nothing with your message. \
                         Send it again in a few minutes.";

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
    /// is, for everyone there to see.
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

impl App {
    /// Finds the feature this message is for, checks access and posts its answer.
    pub(crate) async fn converse(&self, message: PostedMessage) {
        let is_addressed = message.guild.is_none() || message.mentions_dobby;
        let channel = message.at.channel;
        let answer = match self.find_and_run(message, is_addressed).await {
            Ok(answer) => answer,
            Err(error) => {
                tracing::warn!(%error, "a conversation failed");
                is_addressed.then(|| Message::error(&error))
            }
        };
        let Some(answer) = answer else { return };
        if let Err(error) = self.services.discord.send(Destination::Channel(channel), &answer).await
        {
            tracing::warn!(%error, "an answer could not be sent");
        }
    }

    async fn find_and_run(
        &self,
        message: PostedMessage,
        is_addressed: bool,
    ) -> Result<Option<Message>> {
        let mut found: Option<(AccessLevel, &dyn Conversation)> = None;
        for spec in self.registry.conversations() {
            match &spec.handler {
                ConversationHandler::Open(open) => {
                    if open.owns(self, &message).await? {
                        found = Some((spec.access, &**open));
                        break;
                    }
                }
                ConversationHandler::Chat(chat) if is_addressed => {
                    found = Some((spec.access, &**chat));
                }
                ConversationHandler::Chat(_) => {}
            }
        }
        let Some((access, handler)) = found else { return Ok(None) };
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
        let caller = Caller { user, level, channel, guild: message.guild };
        handler.run(self, ConversationCall { caller, message }).await
    }
}
