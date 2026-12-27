//! From Instagram to Discord. The place in each conversation is saved after every message, so a
//! failure or a restart repeats at most the message it was at and loses nothing, with some rare
//! exceptions: more than 100 conversations with news at once, and a conversation that keeps failing
//! while more than 20 newer ones succeed. Of more than 20 messages in one conversation between two
//! runs, the oldest are left out, and the thread says that some may be missing.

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
use dobby_store::SeenDm;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use std::time::Duration;

const CONVERSATIONS: usize = 20;
const MAX_PAGES: usize = 5;
const MESSAGES: usize = 20;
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
    let conversations = changed(app, relay.since).await?;
    if conversations.is_empty() {
        return Ok(());
    }
    let arguments = json!({"ig_user_id": "me", "fields": "id,user_id,username"});
    let account = app.call_service(Service::Instagram, instagram::ACCOUNT, arguments).await?;
    let ours: Vec<String> =
        ["id", "user_id", "username"].iter().filter_map(|n| answer::text(&account, &[n])).collect();
    if ours.is_empty() {
        // Dobby would take the club's own messages for somebody else's.
        return Err(unreadable());
    }
    let mut result = Ok(());
    // The oldest first: what a time limit leaves for next time is then in front of all that is known,
    // where `changed` looks.
    for conversation in conversations.into_iter().rev() {
        // One that fails is tried again next time and does not stop the others.
        let work = pass_on_one(app, relay, &conversation, &ours);
        let work = tokio::time::timeout(TIME_LIMIT, work).await;
        if let Err(error) = work.unwrap_or(Err(Error::new(ErrorKind::Timeout, CONTEXT))) {
            tracing::warn!(%error, "an Instagram conversation was not passed on");
            result = Err(error);
        }
    }
    result
}

/// Conversations that may have something new.
async fn changed(app: &App, since: Timestamp) -> Result<Vec<Conversation>> {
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
            let is_new = changed_at >= floor
                && match dms.conversation(&id).await? {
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
            _ => break,
        }
    }
    Ok(changed)
}

async fn pass_on_one(
    app: &App,
    relay: RelayTo,
    conversation: &Conversation,
    ours: &[String],
) -> Result<()> {
    let dms = app.services.store.dms();
    let known = dms.conversation(&conversation.id).await?;
    let last_message = known.as_ref().and_then(|known| known.last_message.clone());
    let mut floor = relay.since.max(dms.oldest_known(app.now()));
    if let Some(known) = &known {
        floor = floor.max(known.last_message_at);
    }
    let (fresh, is_complete) = fresh(app, &conversation.id, last_message.as_deref(), floor).await?;
    let mut thread = known.and_then(|known| known.open_thread);
    let mut gap = !is_complete;
    for dm in fresh {
        let is_ours = ours.iter().any(|our| *our == dm.from || our.eq_ignore_ascii_case(&dm.name));
        if !is_ours {
            let at = post(app, relay.channel, &conversation.id, thread, &dm, gap).await?;
            thread = Some(at);
            gap = false;
        }
        let from = (!is_ours).then_some(dm.from);
        let conversation = conversation.id.clone();
        dms.seen(SeenDm { conversation, message: dm.id, at: dm.at, from }).await?;
    }
    dms.read_up_to(&conversation.id, conversation.changed_at).await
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

/// Posts it in the conversation's open thread, or in a new one. Returns the thread.
async fn post(
    app: &App,
    channel: ChannelId,
    conversation: &str,
    thread: Option<ChannelId>,
    dm: &Dm,
    gap: bool,
) -> Result<ChannelId> {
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
            Ok(_) => return Ok(thread),
            // Someone deleted the thread.
            Err(error) if error.kind() == ErrorKind::NotFound => {}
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
    Ok(thread)
}
