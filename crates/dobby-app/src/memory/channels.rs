//! Choosing what to remember. For Dobby's page, which checks that the person is an admin.

use super::compare;
use crate::App;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, UserId},
    ports::discord::ChannelPlace,
};

/// Remembers a channel and its threads: from now on, and what was posted in the last 90 days.
pub async fn turn_on(app: &App, channel: ChannelId, by: UserId) -> Result<()> {
    let channels = app.services.discord.channels().await?;
    if !channels.iter().any(|known| known.id == channel) {
        return Err(Error::new(ErrorKind::InvalidInput, "turning a channel's memory on")
            .told("Choose a channel of the server. Its threads are included."));
    }
    app.services.store.messages().turn_on(channel, by, app.now()).await?;
    compare::plan(app, ChannelPlace { id: channel, parent: None }, compare::Reach::Kept).await
}

/// Forgets a channel and its threads at once, with their summaries and decisions. Ask first: turning
/// it on again brings back at most the last 90 days.
pub async fn turn_off(app: &App, channel: ChannelId, by: UserId) -> Result<()> {
    app.services.store.messages().turn_off(channel, by, app.now()).await
}
