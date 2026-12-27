//! Links to the messages an answer rests on.

use super::GUILD;
use crate::App;
use dobby_core::{
    Result,
    ids::{ChannelId, GuildId, MessageId},
    output::{Link, Message},
};

/// Per statement. More would hide the text.
const MAX_LINKS: usize = 2;

pub struct Links(Option<GuildId>);

impl Links {
    /// `here` is where the question was asked.
    pub async fn new(app: &App, here: Option<GuildId>) -> Result<Self> {
        Ok(Self(match here {
            Some(guild) => Some(guild),
            None => app.services.store.settings().get(&GUILD).await?,
        }))
    }

    /// Adds numbered links to messages of one channel or thread.
    pub fn cite(&self, message: Message, channel: ChannelId, sources: &[MessageId]) -> Message {
        let Some(guild) = self.0 else { return message };
        sources.iter().take(MAX_LINKS).fold(message, |message, id| {
            match Link::to_message("source", guild, channel, *id) {
                Ok(link) => message.cite(link),
                Err(_) => message,
            }
        })
    }
}
