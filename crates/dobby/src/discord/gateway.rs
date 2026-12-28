//! The live connection: it hears what happens in the server and passes it on in order.

use super::{
    Connection,
    client::{Rest, is_system},
    interactions,
};
use dobby_app::{
    App,
    events::{Hiding, changes},
};
use dobby_core::{
    ids::{ChannelId, MessageId, UserId},
    ports::discord::{DiscordEvent, MessageRef},
};
use dobby_store::MessageChange;
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
};
use twilight_gateway::{
    CloseFrame, ConfigBuilder, Event, EventTypeFlags, Intents, Shard, ShardId, ShardState,
    StreamExt as _, error::ReceiveMessageErrorType,
};
use twilight_model::{
    channel::Message,
    gateway::CloseCode,
    id::{Id, marker::ApplicationMarker},
};

/// Messages in the server and in DMs, with their text, and changes to channels and threads. Members
/// and roles are asked for when they matter.
const INTENTS: Intents = Intents::GUILDS
    .union(Intents::GUILD_MESSAGES)
    .union(Intents::DIRECT_MESSAGES)
    .union(Intents::MESSAGE_CONTENT);

const EVENTS: EventTypeFlags = EventTypeFlags::READY
    .union(EventTypeFlags::RESUMED)
    .union(EventTypeFlags::MESSAGE_CREATE)
    .union(EventTypeFlags::MESSAGE_UPDATE)
    .union(EventTypeFlags::MESSAGE_DELETE)
    .union(EventTypeFlags::MESSAGE_DELETE_BULK)
    .union(EventTypeFlags::CHANNEL_DELETE)
    .union(EventTypeFlags::THREAD_DELETE)
    .union(EventTypeFlags::INTERACTION_CREATE);

/// Discord refuses the token or the settings. Someone may fix the settings meanwhile.
const AFTER_REFUSAL: Duration = Duration::from_secs(5 * 60);
const AFTER_BUG: Duration = Duration::from_secs(10);
const GOODBYE: Duration = Duration::from_secs(3);

/// Between tries to register the commands.
fn register_again() -> impl Iterator<Item = Duration> {
    [5, 30, 120].into_iter().chain(std::iter::repeat(600)).map(Duration::from_secs)
}

enum Ended {
    Stopped,
    Refused,
}

/// Stays connected until `stop` turns true. The library reconnects by itself; this starts over when it
/// can't.
pub async fn run(connection: Arc<Connection>, app: Arc<App>, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        // In a task of its own, so that a panic ends only this connection.
        let once = connect(Arc::clone(&connection), Arc::clone(&app), stop.clone());
        let ended = tokio::spawn(once).await;
        app.checks.discord(false);
        let pause = match ended {
            Ok(Ended::Stopped) => return,
            Ok(Ended::Refused) => AFTER_REFUSAL,
            Err(_) => {
                tracing::error!("the Discord connection broke; starting it again");
                AFTER_BUG
            }
        };
        let _ = tokio::time::timeout(pause, stopped(&mut stop)).await;
    }
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// From the shard to the task that handles events one by one, so that slow work never keeps the
/// connection from answering Discord.
enum Heard {
    /// Everything may have changed: the first connection, or one that could not go on where the last
    /// one ended.
    NewSession,
    /// An event that can't be read, so nobody knows what it was about.
    Unreadable,
    Posted(Box<Message>, UserId),
    Edited(Box<Message>, UserId, Hiding),
    Gone(Box<DiscordEvent>, Hiding),
}

async fn connect(
    connection: Arc<Connection>,
    app: Arc<App>,
    mut stop: watch::Receiver<bool>,
) -> Ended {
    let mut config = ConfigBuilder::new(connection.token(), INTENTS);
    if let Some(url) = &connection.gateway_url {
        config = config.proxy_url(url.trim_end_matches('/').to_owned());
    }
    let mut shard = Shard::with_config(ShardId::ONE, config.build());
    let (events, heard) = mpsc::unbounded_channel();
    let handling = tokio::spawn(handle(Arc::clone(&connection), Arc::clone(&app), heard));
    // Until Discord has said who Dobby is, nothing else comes.
    let mut me = UserId::new(0);
    let mut registering = JoinSet::new();
    let gone = |event| {
        let hiding = app.hide(changes(&event));
        Heard::Gone(Box::new(event), hiding)
    };
    let ended = loop {
        let event = tokio::select! {
            event = shard.next_event(EVENTS) => event,
            () = stopped(&mut stop) => {
                say_goodbye(&mut shard).await;
                break Ended::Stopped;
            }
        };
        app.checks.discord(shard.state() == ShardState::Active);
        let event = match event {
            Some(Ok(event)) => event,
            Some(Err(error)) => {
                // Its text quotes the event.
                let what = match error.kind() {
                    ReceiveMessageErrorType::Reconnect => "connecting to Discord failed",
                    ReceiveMessageErrorType::Deserializing { .. } => "an event can't be read",
                    _ => "a message from Discord can't be read",
                };
                tracing::warn!(what, "trouble with the Discord connection");
                if !matches!(error.kind(), ReceiveMessageErrorType::Reconnect) {
                    let _ = events.send(Heard::Unreadable);
                }
                continue;
            }
            None => break Ended::Refused,
        };
        let is_ours = |guild: Option<u64>| guild.is_none_or(|id| id == connection.guild.get());
        let guild = |id: Option<Id<twilight_model::id::marker::GuildMarker>>| id.map(Id::get);
        let next = match event {
            Event::Ready(ready) => {
                me = UserId::new(ready.user.id.get());
                tracing::info!("connected to Discord");
                // Instead of an older try that still goes on.
                registering.abort_all();
                registering.spawn(register(
                    Arc::clone(&connection),
                    Arc::clone(&app),
                    ready.application.id,
                ));
                Heard::NewSession
            }
            Event::Resumed => {
                tracing::info!("connected to Discord again, with nothing missed");
                continue;
            }
            Event::GatewayClose(frame) => {
                report_close(frame.as_ref());
                continue;
            }
            Event::InteractionCreate(interaction) if is_ours(guild(interaction.guild_id)) => {
                let (connection, app) = (Arc::clone(&connection), Arc::clone(&app));
                let (tasks, answer) = (app.tasks.clone(), app.begin_answer());
                let work = tasks.spawn(async move {
                    interactions::answer(&connection.http, &app, interaction.0).await;
                });
                tasks.spawn(async move {
                    // Also until a broken one ended.
                    let _answer = answer;
                    if work.await.is_err() {
                        tracing::error!("answering a command or button broke");
                    }
                });
                continue;
            }
            // "Sam joined" and the like are nothing that a person wrote.
            Event::MessageCreate(message)
                if is_ours(guild(message.guild_id)) && !is_system(&message.message) =>
            {
                Heard::Posted(Box::new(message.message), me)
            }
            // Discord also says "updated" when it adds a link's preview.
            Event::MessageUpdate(message)
                if is_ours(guild(message.guild_id))
                    && !is_system(&message.0)
                    && message.0.edited_timestamp.is_some() =>
            {
                let hiding = app.hide(vec![MessageChange::Edited(MessageRef {
                    channel: ChannelId::new(message.channel_id.get()),
                    message: MessageId::new(message.id.get()),
                })]);
                Heard::Edited(Box::new(message.0), me, hiding)
            }
            Event::MessageDelete(message) if is_ours(guild(message.guild_id)) => {
                gone(DiscordEvent::Deleted {
                    channel: ChannelId::new(message.channel_id.get()),
                    messages: vec![MessageId::new(message.id.get())],
                })
            }
            Event::MessageDeleteBulk(many) if is_ours(guild(many.guild_id)) => {
                gone(DiscordEvent::Deleted {
                    channel: ChannelId::new(many.channel_id.get()),
                    messages: many.ids.iter().map(|id| MessageId::new(id.get())).collect(),
                })
            }
            Event::ChannelDelete(channel) if is_ours(guild(channel.guild_id)) => {
                gone(DiscordEvent::ChannelDeleted { channel: ChannelId::new(channel.id.get()) })
            }
            Event::ThreadDelete(thread) if is_ours(Some(thread.guild_id.get())) => {
                gone(DiscordEvent::ChannelDeleted { channel: ChannelId::new(thread.id.get()) })
            }
            _ => continue,
        };
        if events.send(next).is_err() {
            // The task below broke, which only a bug can do. Start over, and compare.
            tracing::error!("handling Discord's events broke");
            break Ended::Refused;
        }
    };
    drop(events);
    if matches!(ended, Ended::Stopped) {
        // What was heard but not handled is compared at the next start.
        handling.abort();
    }
    // An event in progress ends first, so that two connections never handle events side by side.
    let _ = handling.await;
    ended
}

async fn say_goodbye(shard: &mut Shard) {
    shard.close(CloseFrame::NORMAL);
    let closed = async {
        while let Some(event) = shard.next_event(EventTypeFlags::empty()).await {
            if matches!(event, Ok(Event::GatewayClose(_))) {
                return;
            }
        }
    };
    let _ = tokio::time::timeout(GOODBYE, closed).await;
}

/// Says what to do about it, if it is Discord's last word.
fn report_close(frame: Option<&CloseFrame<'_>>) {
    let code = frame.map(|frame| frame.code);
    let last_word = code.and_then(|code| CloseCode::try_from(code).ok());
    let last_word = last_word.filter(|code| !code.can_reconnect());
    let advice = match last_word {
        None => {
            tracing::info!(code, "Discord closed the connection; connecting again");
            return;
        }
        Some(CloseCode::AuthenticationFailed) => "check the bot token",
        Some(CloseCode::DisallowedIntents) => {
            "turn on the Message Content Intent for the bot in Discord's developer portal"
        }
        Some(_) => "this version of Dobby may be too old",
    };
    tracing::error!(code, advice, "Discord refuses the connection; trying again in 5 minutes");
}

/// Tells Discord the commands, replacing what it knew. Tries until it works.
async fn register(connection: Arc<Connection>, app: Arc<App>, application: Id<ApplicationMarker>) {
    let commands = app.registry.discord_commands();
    let mut pauses = register_again();
    while let Err(error) = connection.register(application, commands.clone()).await {
        tracing::error!(%error, "the commands could not be registered");
        tokio::time::sleep(pauses.next().unwrap_or(AFTER_REFUSAL)).await;
    }
    tracing::info!(count = commands.len(), "the commands are registered");
}

async fn handle(
    connection: Arc<Connection>,
    app: Arc<App>,
    mut heard: mpsc::UnboundedReceiver<Heard>,
) {
    while let Some(next) = heard.recv().await {
        // The answer to a message goes on by itself; Dobby waits for it when it stops.
        match next {
            Heard::NewSession => drop(app.receive(DiscordEvent::Reconnected).await),
            Heard::Unreadable => app.compare_soon().await,
            Heard::Gone(event, hiding) => drop(app.receive_hidden(*event, hiding).await),
            Heard::Posted(message, me) => match connection.rest.place_of(&message).await {
                Ok(known) => {
                    let event = DiscordEvent::Posted(Rest::posted(&message, known, me));
                    drop(app.receive(event).await);
                }
                Err(error) => {
                    tracing::warn!(%error, "a new message's channel is not known; comparing");
                    app.compare_soon().await;
                }
            },
            Heard::Edited(message, me, hiding) => match connection.rest.place_of(&message).await {
                Ok(known) => {
                    let event = DiscordEvent::Edited(Rest::posted(&message, known, me));
                    drop(app.receive_hidden(event, hiding).await);
                }
                // Without its channel, a listener can't tell whether it remembers the message.
                Err(error) => {
                    tracing::warn!(%error, "an edit's channel is not known; reading it later");
                    app.try_later(hiding).await;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registering_the_commands_never_gives_up() {
        let pauses: Vec<_> = register_again().take(7).map(|pause| pause.as_secs()).collect();
        assert_eq!(pauses, [5, 30, 120, 600, 600, 600, 600]);
    }
}
