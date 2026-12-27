//! Which channels an answer may draw on.

use crate::{App, Caller};
use dobby_core::{
    Result, ids::UserId, ports::discord::ChannelPlace, redaction::Audience,
    visibility::VisibleChannels,
};

/// Who reads an ordinary answer to this caller: the caller alone in a DM, everyone there in a
/// channel. A private reply to a command is `Audience::Person`, wherever it was used.
pub fn audience(caller: &Caller) -> Audience {
    match caller.guild {
        None => Audience::Person(caller.user),
        Some(_) => Audience::Channel(caller.channel),
    }
}

/// The remembered channels that an answer to `asker` may use, as Discord's permissions are now. Every
/// answer from memory asks here, right before it reads and again before it is sent. Never keep it.
///
/// What is posted where others read it uses only what all of them can see, and the asker too.
pub async fn sources_for(app: &App, audience: Audience, asker: UserId) -> Result<VisibleChannels> {
    let mut places: Vec<ChannelPlace> = app.services.store.messages().places().await?;
    let discord = &app.services.discord;
    if let Audience::Channel(channel) = audience {
        let shared = discord.visible_to_all_of(channel, &places).await?;
        places.retain(|place| shared.contains(place.id));
    }
    discord.visible_channels(asker, &places).await
}
