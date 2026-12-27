//! Choosing what to remember. For Dobby's page, which checks that the person is an admin.

use super::compare;
use crate::{App, connectors::INSTAGRAM_RELAY_CHANNEL};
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
    if settings.get(&INSTAGRAM_RELAY_CHANNEL).await? == Some(channel) {
        return Err(Error::new(ErrorKind::InvalidInput, "turning a channel's memory on").told(
            "Instagram messages from people outside the club arrive there, so I never remember it.",
        ));
    }
    if settings.get(&GUILD).await? != Some(guild) {
        settings.set(&GUILD, &guild, Some(by), app.now()).await?;
    }
    app.services.store.channels().remember([channel].into(), by, app.now()).await?;
    let place = ChannelPlace { id: channel, parent: None };
    compare::plan(app, vec![place], compare::Reach::Kept).await
}

/// Forgets a channel and its threads at once, with their summaries and decisions. Ask first: turning
/// it on again brings back at most the last 90 days.
pub async fn turn_off(app: &App, channel: ChannelId, by: UserId) -> Result<()> {
    app.services.store.channels().forget([channel].into(), by, app.now()).await
}

/// Forgets the channel of the Instagram relay, should it be remembered: its threads hold what people
/// outside the club wrote. For the page, after that setting changed. Dobby also checks before it stores
/// a message.
pub async fn keep_relay_out(app: &App) -> Result<()> {
    let store = &app.services.store;
    let Some(relay) = store.settings().get(&INSTAGRAM_RELAY_CHANNEL).await? else {
        return Ok(());
    };
    if store.channels().remembered().await?.contains_key(&relay) {
        store.channels().forget([relay].into(), None, app.now()).await?;
    }
    Ok(())
}
