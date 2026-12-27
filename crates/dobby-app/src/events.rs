//! What Dobby does with an event from Discord.

use crate::{App, feature::EventListener};
use dobby_core::{Result, ports::discord::DiscordEvent, ports::discord::MessageRef};
use dobby_store::{MessageChange, PendingChange};
use std::{sync::Arc, time::Duration};
use tokio::task::JoinHandle;

/// For one listener and event. Later events wait meanwhile.
const TIME_LIMIT: Duration = Duration::from_secs(10);

impl App {
    /// Handles one event. The connection calls this for each event in the order they came, and waits
    /// for it before the next: a deletion must not overtake its message.
    ///
    /// An edit or deletion first hides what it touches. It stays hidden until every listener handled
    /// it, however often that has to be tried. Answering a message happens in the returned task.
    pub async fn receive(self: &Arc<Self>, event: DiscordEvent) -> Option<JoinHandle<()>> {
        let changes =
            if self.registry.listeners().next().is_some() { changes(&event) } else { vec![] };
        let begun = if changes.is_empty() {
            vec![]
        } else {
            let begun = self.services.store.changes().begin(changes, self.now()).await;
            begun.unwrap_or_else(|error| {
                tracing::error!(%error, "a change in Discord could not be recorded");
                vec![]
            })
        };
        if self.hear(&event).await {
            self.finish(&begun).await;
        }
        let DiscordEvent::Posted(message) = event else { return None };
        if message.author_is_bot {
            return None;
        }
        let app = Arc::clone(self);
        Some(tokio::spawn(async move { app.converse(message).await }))
    }

    /// Tries the edits and deletions again that a listener could not handle. Calls `heard` after each
    /// one the listeners were told of, because they may have added jobs.
    pub(crate) async fn retry_changes(&self, heard: impl Fn() + Send + Sync) -> Result<()> {
        while let Some(pending) = self.services.store.changes().retry(self.now()).await? {
            let event = match pending.change {
                MessageChange::ChannelDeleted(channel) => DiscordEvent::ChannelDeleted { channel },
                MessageChange::Deleted(at) => deleted(at),
                // Only its ID was kept, so ask for the text as it is now.
                MessageChange::Edited(at) => match self.services.discord.message(at).await {
                    Ok(Some(message)) => DiscordEvent::Edited(message),
                    Ok(None) => deleted(at),
                    Err(error) => {
                        tracing::warn!(%error, "an edited message could not be read again");
                        continue;
                    }
                },
            };
            let all_handled = self.hear(&event).await;
            heard();
            if all_handled {
                self.finish(&[pending]).await;
            }
        }
        Ok(())
    }

    /// Tells every listener. One that fails does not stop the others. Returns whether none did.
    async fn hear(&self, event: &DiscordEvent) -> bool {
        let mut all_handled = true;
        for (feature, listener) in self.registry.listeners() {
            if let Err(error) = self.tell(listener, event).await {
                all_handled = false;
                tracing::error!(feature, %error, "a feature could not handle a Discord event");
            }
        }
        all_handled
    }

    async fn tell(&self, listener: &dyn EventListener, event: &DiscordEvent) -> Result<()> {
        tokio::time::timeout(TIME_LIMIT, listener.hear(self, event)).await.unwrap_or_else(|_| {
            Err(dobby_core::Error::internal("handling a Discord event: too slow"))
        })
    }

    async fn finish(&self, changes: &[PendingChange]) {
        if changes.is_empty() {
            return;
        }
        if let Err(error) = self.services.store.changes().done(changes).await {
            tracing::error!(%error, "a handled change stays listed and will be tried again");
        }
    }
}

fn deleted(at: MessageRef) -> DiscordEvent {
    DiscordEvent::Deleted { channel: at.channel, messages: vec![at.message] }
}

fn changes(event: &DiscordEvent) -> Vec<MessageChange> {
    match event {
        DiscordEvent::Posted(_) | DiscordEvent::Reconnected => vec![],
        DiscordEvent::Edited(message) => vec![MessageChange::Edited(message.at)],
        DiscordEvent::Deleted { channel, messages } => {
            let at = |message: &_| MessageRef { channel: *channel, message: *message };
            messages.iter().map(|message| MessageChange::Deleted(at(message))).collect()
        }
        DiscordEvent::ChannelDeleted { channel } => vec![MessageChange::ChannelDeleted(*channel)],
    }
}
