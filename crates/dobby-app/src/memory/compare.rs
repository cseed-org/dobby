//! Comparing what is stored with Discord: after a disconnect, after a restore, and when a channel is
//! turned on. It finds what was posted, edited and deleted while Dobby did not hear it.
//!
//! What it finds goes through [`dobby_store::Changes`], which hides it at once and makes every
//! feature hear of it within a minute.

use crate::{App, jobs::JobHandler};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, MessageId},
    ports::discord::{ChannelPlace, MessageRange, MessageRef},
};
use dobby_store::{ClaimedJob, Fingerprint, MESSAGES_KEPT, MessageChange};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const JOB: &str = "memory_compare";
/// Requests to Discord in one run. Reminders wait for the same runner, so the rest is another run.
const PAGES: u32 = 5;
/// Known messages looked at per page. More than a page has, for when many of them are gone.
const KNOWN: u32 = 500;
/// Messages looked up one by one, in place of a page.
const SINGLE: u32 = 4;
/// Discord's IDs count milliseconds from here.
const DISCORD_EPOCH_MS: i64 = 1_420_070_400_000;

/// How far back to compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The 90 days that messages are kept.
    Kept,
    /// Also the older messages that a summary or decision points to.
    Everything,
}

#[derive(Serialize, Deserialize)]
struct Step {
    channel: ChannelId,
    parent: Option<ChannelId>,
    after: MessageId,
}

/// Compares every place Dobby has something from.
pub async fn plan_all(app: &App, reach: Reach) -> Result<()> {
    let messages = app.services.store.messages();
    let reach = if messages.has_unchecked().await? { Reach::Everything } else { reach };
    let places = messages.places().await?;
    for channel in messages.places_of_tasks().await? {
        if !places.iter().any(|place| place.id == channel) {
            plan(app, ChannelPlace { id: channel, parent: None }, reach).await?;
        }
    }
    for place in places {
        plan(app, place, reach).await?;
    }
    Ok(())
}

pub async fn plan(app: &App, place: ChannelPlace, reach: Reach) -> Result<()> {
    let after = match reach {
        Reach::Kept => first_kept(app.now()),
        Reach::Everything => MessageId::new(0),
    };
    add(app, Step { channel: place.id, parent: place.parent, after }, app.now()).await
}

async fn add(app: &App, step: Step, occurrence: Timestamp) -> Result<()> {
    let key = format!("{JOB}:{}:{}", step.channel, step.after);
    let payload = serde_json::to_value(&step)
        .map_err(|error| Error::internal("planning a comparison").caused_by(error))?;
    app.add_job(JOB, key, occurrence, app.now(), payload).await.map(drop)
}

/// Right before the oldest ID a message of the last 90 days can have.
fn first_kept(now: Timestamp) -> MessageId {
    let ms = (now - MESSAGES_KEPT).as_millisecond() - DISCORD_EPOCH_MS;
    MessageId::new((ms.max(0).cast_unsigned() << 22).saturating_sub(1))
}

pub struct Compare;

#[async_trait]
impl JobHandler for Compare {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()> {
        let mut step: Step = serde_json::from_value(job.payload.clone())
            .map_err(|error| Error::internal("reading a comparison's job").caused_by(error))?;
        for _ in 0..PAGES {
            let next = match compare_page(app, &step).await {
                Ok(None) if step.parent.is_none() => {
                    plan_new_threads(app, step.channel, job.occurrence).await.map(|()| None)
                }
                next => next,
            };
            match next {
                Ok(Some(after)) => step.after = after,
                Ok(None) => return Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    // The channel or thread is gone, and so must be what came from it.
                    let gone = vec![MessageChange::ChannelDeleted(step.channel)];
                    app.services.store.changes().begin(gone, app.now()).await?;
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
        add(app, step, job.occurrence).await
    }
}

/// Reads the threads that began while Dobby did not hear it. The known ones are compared anyway.
async fn plan_new_threads(app: &App, channel: ChannelId, occurrence: Timestamp) -> Result<()> {
    let messages = app.services.store.messages();
    if !messages.remembered().await?.contains(&channel) {
        // Only a meeting's decision is known from here.
        return Ok(());
    }
    let threads = app.services.discord.threads(channel, app.now() - MESSAGES_KEPT).await?;
    let known = messages.places().await?;
    let after = first_kept(app.now());
    for thread in threads.into_iter().filter(|thread| !known.contains(thread)) {
        add(app, Step { channel: thread.id, parent: Some(channel), after }, occurrence).await?;
    }
    Ok(())
}

/// Compares one page and returns where the next one starts, or `None` at the end.
async fn compare_page(app: &App, step: &Step) -> Result<Option<MessageId>> {
    let (store, discord, now) = (&app.services.store, &app.services.discord, app.now());
    let remembered = store.messages().remembered().await?;
    if !remembered.contains(&step.parent.unwrap_or(step.channel)) {
        return look_up(app, step).await;
    }
    // What is known comes first: a message stored after the page was read is not missing from it.
    let known = store.messages().known(step.channel, step.after, KNOWN).await?;
    // Nothing older than the 90 days and than what is known matters, so skip it.
    let first = known.first().map_or(u64::MAX, |known| known.id.get().saturating_sub(1));
    let after = step.after.max(MessageId::new(first.min(first_kept(now).get())));
    let page = discord.messages(step.channel, MessageRange::After(after)).await?;

    let mut until =
        page.last().map_or(MessageId::new(i64::MAX.unsigned_abs()), |last| last.at.message);
    if known.len() >= KNOWN as usize
        && let Some(last) = known.last()
    {
        until = until.min(last.id);
    }
    let found: HashMap<MessageId, Fingerprint> = page
        .iter()
        .map(|message| {
            let id = message.at.message;
            (id, Fingerprint::of(id, message.content.expose()))
        })
        .collect();
    let mut changes = Vec::new();
    for known in known.iter().filter(|known| known.id <= until) {
        let at = MessageRef { channel: step.channel, message: known.id };
        match found.get(&known.id) {
            None => changes.push(MessageChange::Deleted(at)),
            Some(now_says) if known.fingerprint.as_ref().is_some_and(|then| then != now_says) => {
                changes.push(MessageChange::Edited(at))
            }
            Some(_) => {}
        }
    }
    // One message can be known in more than one way.
    changes.dedup();
    if !changes.is_empty() {
        tracing::info!(count = changes.len(), "found changes that Dobby had not heard of");
        store.changes().begin(changes, now).await?;
    }
    let stored: HashSet<MessageId> =
        known.iter().filter(|known| known.is_stored).map(|known| known.id).collect();
    let is_end = page.is_empty() && known.len() < KNOWN as usize;
    let mut missed = page;
    missed.retain(|message| !stored.contains(&message.at.message));
    for message in &mut missed {
        // Discord does not tell it for a message that is read later.
        message.parent = message.parent.or(step.parent);
    }
    store.messages().save(missed, now).await?;
    store.messages().checked(step.channel, step.after, until).await?;
    Ok((!is_end).then_some(until))
}

/// The same where Dobby does not remember: only a meeting's decision or a task came from there, so it
/// asks for their messages alone and does not read what else was said.
async fn look_up(app: &App, step: &Step) -> Result<Option<MessageId>> {
    let messages = app.services.store.messages();
    let known = messages.known(step.channel, step.after, SINGLE).await?;
    let mut changes = Vec::new();
    for known in &known {
        let at = MessageRef { channel: step.channel, message: known.id };
        let Some(message) = app.services.discord.message(at).await? else {
            changes.push(MessageChange::Deleted(at));
            continue;
        };
        let now_says = Fingerprint::of(known.id, message.content.expose());
        if known.fingerprint.as_ref().is_some_and(|then| *then != now_says) {
            changes.push(MessageChange::Edited(at));
        }
    }
    changes.dedup();
    if !changes.is_empty() {
        app.services.store.changes().begin(changes, app.now()).await?;
    }
    let next = known.last().filter(|_| known.len() >= SINGLE as usize).map(|last| last.id);
    let until = next.unwrap_or(MessageId::new(i64::MAX.unsigned_abs()));
    messages.checked(step.channel, step.after, until).await?;
    Ok(next)
}
