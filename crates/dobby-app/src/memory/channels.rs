//! Choosing what to remember. For Dobby's page, which checks that the person is an admin.

use super::compare;
use crate::App;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, GuildId, UserId},
    ports::discord::ChannelPlace,
};
use dobby_store::Setting;

/// The server that the remembered channels are in, for links to messages: in a DM Discord does not
/// tell it.
pub const GUILD: Setting<GuildId> = Setting::new("memory.guild");

/// Remembers a channel and its threads: from now on, and what was posted in the last 90 days.
pub async fn turn_on(app: &App, guild: GuildId, channel: ChannelId, by: UserId) -> Result<()> {
    let channels = app.services.discord.channels().await?;
    if !channels.iter().any(|known| known.id == channel) {
        return Err(Error::new(ErrorKind::InvalidInput, "turning a channel's memory on")
            .told("Choose a channel of the server. Its threads are included."));
    }
    let settings = app.services.store.settings();
    if settings.get(&GUILD).await? != Some(guild) {
        settings.set(&GUILD, &guild, Some(by), app.now()).await?;
    }
    app.services.store.messages().turn_on(channel, by, app.now()).await?;
    let place = ChannelPlace { id: channel, parent: None };
    compare::plan(app, vec![place], compare::Reach::Kept).await
}

/// Forgets a channel and its threads at once, with their summaries and decisions. Ask first: turning
/// it on again brings back at most the last 90 days.
pub async fn turn_off(app: &App, channel: ChannelId, by: UserId) -> Result<()> {
    app.services.store.messages().turn_off(channel, by, app.now()).await
}
