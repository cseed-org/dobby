//! From Instagram to Discord. The place in each conversation is saved after every message, so a
//! failure or a restart repeats at most the message it was at and loses nothing, with one rare
//! exception: more than 100 conversations with news at once, which the channel is told. Of more than 20
//! messages in one conversation between two runs, the oldest are left out, and the thread says that some
//! may be missing.
//!
//! Every conversation with news waits until it was read. Who has no open thread also waits for room:
//! anyone can write to the club, and may not fill the channel. Only the conversation's ID waits here.

use super::RelayTo;
use crate::{
    App,
    connectors::{actions::instagram, answer},
};
use dobby_core::{
    Error, ErrorKind, Result,
    ids::ChannelId,
    output::Message,
    ports::{connectors::Service, discord::Destination},
};
use dobby_store::{SeenDm, WaitingDm};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use std::time::Duration;

const CONVERSATIONS: usize = 20;
const MAX_PAGES: usize = 5;
const MESSAGES: usize = 20;
/// For conversations without an open thread. The others go on in any case.
const NEW_THREADS_AN_HOUR: u32 = 20;
/// Instagram's times are in whole seconds: something new can have the time of what was read already.
const RECENT: SignedDuration = SignedDuration::from_mins(3);
/// One that hangs may not use up the whole run, or nobody who wrote later is passed on.
const TIME_LIMIT: Duration = Duration::from_secs(10);
const CONTEXT: &str = "reading Instagram DMs";

struct Conversation {
    id: String,
    changed_at: Timestamp,
}

struct Dm {
    id: String,
    at: Timestamp,
    from: String,
    name: String,
    text: String,
}

fn unreadable() -> Error {
    Error::new(ErrorKind::Unavailable, CONTEXT)
}

fn time(value: &Value) -> Result<Timestamp> {
    value.as_str().and_then(|time| time.parse().ok()).ok_or_else(unreadable)
}

fn id(value: &Value) -> Result<String> {
    value.as_str().filter(|id| answer::is_id(id)).map(str::to_owned).ok_or_else(unreadable)
}

pub(super) async fn pass_on(app: &App, relay: RelayTo) -> Result<()> {
    let dms = app.services.store.dms();
    let (changed, is_complete) = changed(app, relay.since).await?;
    // Before anything is noted: if it can't be said now, the next run finds the same again.
    let is_told = !is_complete && !dms.backlog(app.now()).await?.was_told_of_missing;
    if is_told {
        tell(app, relay.channel, None).await?;
    }
    // All of them, before any work: `changed` looks no further than what is known, so whatever the run
    // doesn't get to has to wait here. The oldest first, for when it stops in between.
    let noted_at = app.now();
    for conversation in changed.into_iter().rev() {
        dms.wait(&conversation.id, conversation.changed_at, noted_at).await?;
    }
    if is_told {
        dms.told_of_missing(app.now()).await?;
    }
    let next = dms.waiting(has_room(app).await?).await?;
    let result = if next.is_empty() { Ok(()) } else { pass_on_all(app, relay, next).await };
    let backlog = dms.backlog(app.now()).await?;
    if backlog.opened >= NEW_THREADS_AN_HOUR && backlog.is_untold && !backlog.was_told {
        tell(app, relay.channel, Some(backlog.waiting)).await?;
        dms.told(app.now()).await?;
    }
    result
}

/// Says how many wait for a thread, or with `None` that there is more news than Dobby can list. Each at
/// most once an hour, so it says everything that can happen until then.
async fn tell(app: &App, channel: ChannelId, waiting: Option<u32>) -> Result<()> {
    let most = CONVERSATIONS * MAX_PAGES;
    let start = match waiting {
        Some(1) => "One conversation on Instagram waits for a thread here.".to_owned(),
        Some(count) => format!("{count} conversations on Instagram wait for a thread here."),
        None => format!("More than {most} conversations on Instagram have news at once."),
    };
    let message = Message::new(format!(
        "{start} Dobby opens at most {NEW_THREADS_AN_HOUR} new threads an hour, and the others get \
         theirs later. If more than {most} have news at once, some messages may never arrive here, also \
         in threads that exist: open Instagram to see them all.",
    ));
    app.services.discord.send(Destination::Channel(channel), &message).await.map(|_| ())
}

async fn has_room(app: &App) -> Result<bool> {
    // The time now, not when the run began: the threads of this run count too.
    let backlog = app.services.store.dms().backlog(app.now()).await?;
    Ok(backlog.opened < NEW_THREADS_AN_HOUR)
}

async fn pass_on_all(app: &App, relay: RelayTo, conversations: Vec<WaitingDm>) -> Result<()> {
    let arguments = json!({"ig_user_id": "me", "fields": "id,user_id,username"});
    let account = app.call_service(Service::Instagram, instagram::ACCOUNT, arguments).await?;
    let ours: Vec<String> =
        ["id", "user_id", "username"].iter().filter_map(|n| answer::text(&account, &[n])).collect();
    if ours.is_empty() {
        // Dobby would take the club's own messages for somebody else's.
        return Err(unreadable());
    }
    let mut result = Ok(());
    for conversation in conversations {
        if !conversation.has_thread && !has_room(app).await? {
            continue;
        }
        // One that fails is tried again next time and does not stop the others.
        let work = pass_on_one(app, relay, &conversation, &ours);
        let work = tokio::time::timeout(TIME_LIMIT, work).await;
        if let Err(error) = work.unwrap_or(Err(Error::new(ErrorKind::Timeout, CONTEXT))) {
            tracing::warn!(%error, "an Instagram conversation was not passed on");
            app.services.store.dms().wait_again(&conversation.conversation, app.now()).await?;
            result = Err(error);
        }
    }
    result
}

/// Conversations that may have something new, the newest first, and whether that is all of them.
async fn changed(app: &App, since: Timestamp) -> Result<(Vec<Conversation>, bool)> {
    let dms = app.services.store.dms();
    let floor = since.max(dms.oldest_known(app.now()));
    let mut changed = Vec::new();
    let mut arguments = json!({
        "platform": "instagram", "fields": "id,updated_time", "limit": CONVERSATIONS,
    });
    for _ in 0..MAX_PAGES {
        let answer = app
            .call_service(Service::Instagram, instagram::CONVERSATIONS, arguments.clone())
            .await?;
        let page = answer::list(&answer, &["data"]).ok_or_else(unreadable)?;
        let mut all_new = !page.is_empty();
        for item in page {
            let (id, changed_at) = (id(&item["id"])?, time(&item["updated_time"])?);
            let known = dms.conversation(&id).await?;
            let is_new = changed_at >= floor
                && match known {
                    Some(known) => changed_at > known.changed_at || changed_at > app.now() - RECENT,
                    None => true,
                };
            if is_new {
                changed.push(Conversation { id, changed_at });
            } else {
                all_new = false;
            }
        }
        // The newest come first, so after one that is known the rest is known too.
        match answer::after(&answer) {
            Some(after) if all_new => arguments["after"] = json!(after),
            _ => return Ok((changed, true)),
        }
    }
    Ok((changed, false))
}

async fn pass_on_one(
    app: &App,
    relay: RelayTo,
    waiting: &WaitingDm,
    ours: &[String],
) -> Result<()> {
    let dms = app.services.store.dms();
    let conversation = &waiting.conversation;
    let known = dms.conversation(conversation).await?;
    let last_message = known.as_ref().and_then(|known| known.last_message.clone());
    let mut floor = relay.since.max(dms.oldest_known(app.now()));
    if let Some(known) = &known {
        floor = floor.max(known.last_message_at);
    }
    let (fresh, is_complete) = fresh(app, conversation, last_message.as_deref(), floor).await?;
    let mut thread = known.and_then(|known| known.open_thread);
    let mut gap = !is_complete;
    for dm in fresh {
        let is_ours = ours.iter().any(|our| *our == dm.from || our.eq_ignore_ascii_case(&dm.name));
        if !is_ours {
            thread = post(app, relay.channel, conversation, thread, &dm, gap).await?;
            if thread.is_none() {
                // Its turn comes later, from this message on.
                return Ok(());
            }
            gap = false;
        }
        let from = (!is_ours).then_some(dm.from);
        let conversation = conversation.clone();
        dms.seen(SeenDm { conversation, message: dm.id, at: dm.at, from }).await?;
    }
    dms.read_up_to(conversation, waiting.changed_at).await
}

/// The messages after the last one handled, oldest first, and whether that is all of them.
async fn fresh(
    app: &App,
    conversation: &str,
    last_message: Option<&str>,
    floor: Timestamp,
) -> Result<(Vec<Dm>, bool)> {
    let arguments = json!({
        "conversation_id": conversation, "fields": "id,created_time,from,to,message",
        "limit": MESSAGES,
    });
    let answer = app.call_service(Service::Instagram, instagram::MESSAGES, arguments).await?;
    let items = answer::list(&answer, &["data"]).ok_or_else(unreadable)?;
    let mut fresh = Vec::new();
    // Newest first.
    for item in items {
        let (id, at) = (id(&item["id"])?, time(&item["created_time"])?);
        if last_message == Some(&*id) || at < floor {
            fresh.reverse();
            return Ok((fresh, true));
        }
        let from = &item["from"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        fresh.push(Dm {
            id,
            at,
            from: self::id(&from["id"])?,
            name: text(&from["username"]),
            text: text(&item["message"]),
        });
    }
    fresh.reverse();
    Ok((fresh, items.len() < MESSAGES))
}

/// Posts it in the conversation's open thread, or in a new one. Returns the thread, or `None` if that
/// one is gone and there is no room for a new one.
async fn post(
    app: &App,
    channel: ChannelId,
    conversation: &str,
    thread: Option<ChannelId>,
    dm: &Dm,
    gap: bool,
) -> Result<Option<ChannelId>> {
    let is_name = !dm.name.is_empty()
        && dm.name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'));
    let who = if is_name { format!("@{}", dm.name) } else { "someone".to_owned() };
    let time = dm.at.to_zoned_datetime(app.time_zone().await?).strftime("%b %-d, %-I:%M %p");
    let heading = format!("{who} on Instagram, {time}:");
    let after = |start: Message| {
        let start = if gap {
            start.then("Earlier messages may be missing here. Open Instagram to see them.\n")
        } else {
            start
        };
        let message = start.then(&heading);
        if dm.text.trim().is_empty() {
            message.then("\n(a picture, a reaction or something else: open Instagram to see it)")
        } else {
            message.exact(&dm.text)
        }
    };
    if let Some(thread) = thread {
        let message = after(Message::default());
        match app.services.discord.send(Destination::Channel(thread), &message).await {
            Ok(_) => return Ok(Some(thread)),
            // Someone deleted the thread.
            Err(error) if error.kind() == ErrorKind::NotFound => {
                app.services.store.dms().close_thread(thread, None, app.now()).await?;
                if !has_room(app).await? {
                    return Ok(None);
                }
            }
            Err(error) => return Err(error),
        }
    }
    let thread =
        app.services.discord.create_thread(channel, &format!("Instagram DM: {who}")).await?;
    app.services.store.dms().open_thread(conversation, thread, app.now()).await?;
    let hint = "Officers: every message you write here becomes a draft of the answer. Dobby shows \
                it to you first and sends it only when you confirm. `/dm close` ends this without an answer.\n\n";
    let message = after(Message::new(hint));
    app.services.discord.send(Destination::Channel(thread), &message).await?;
    Ok(Some(thread))
}
