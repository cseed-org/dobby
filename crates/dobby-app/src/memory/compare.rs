//! Comparing what is stored with Discord: after a disconnect, after a restore, and when a channel is
//! turned on. It finds what was posted, edited and deleted while Dobby did not hear it.
//!
//! What it finds goes through [`dobby_store::Changes`], which hides it at once and makes every
//! feature hear of it within a minute. Nothing counts as deleted only because Discord sent nothing: that
//! is also what it sends without the permission to read a channel's history.

use crate::{App, jobs::JobHandler};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, MessageId},
    ports::discord::{ChannelPlace, MessageRange, MessageRef, PostedMessage},
};
use dobby_store::{ClaimedJob, Fingerprint, KnownMessage, MESSAGES_KEPT, MessageChange};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const JOB: &str = "memory_compare";
/// Requests to Discord in one run. The rest is another run, so that a restart loses little.
const PAGES: u32 = 5;
/// Known messages looked at per page. More than a page has, for when many of them are gone.
const KNOWN: u32 = 500;
/// Messages looked up one by one, in place of a page.
const SINGLE: usize = 4;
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

/// Compares the places Dobby has something from, and what a restored backup left unchecked.
pub async fn plan_all(app: &App, reach: Reach) -> Result<()> {
    let messages = app.services.store.messages();
    let everywhere = messages.places().await?;
    let mut places = match reach {
        // Of the older threads, `plan_threads` finds those that people write in again.
        Reach::Kept => messages.places_since(app.now() - MESSAGES_KEPT).await?,
        Reach::Everything => everywhere.clone(),
    };
    for channel in messages.places_of_tasks().await? {
        if !places.iter().any(|place| place.id == channel) {
            let known = everywhere.iter().find(|place| place.id == channel);
            places.push(known.copied().unwrap_or(ChannelPlace { id: channel, parent: None }));
        }
    }
    let unchecked = messages.unchecked_places().await?;
    let is_unchecked = |place: &ChannelPlace| unchecked.iter().any(|known| known.id == place.id);
    let rest = places.into_iter().filter(|place| !is_unchecked(place));
    let rest = rest.map(|place| (place, reach)).collect::<Vec<_>>();
    let all = unchecked.iter().map(|place| (*place, Reach::Everything)).chain(rest);
    add(app, all.map(|(place, reach)| start(app, place, reach)).collect()).await
}

/// Only what a restored backup left unchecked.
pub async fn plan_unchecked(app: &App) -> Result<()> {
    let places = app.services.store.messages().unchecked_places().await?;
    let steps = places.into_iter().map(|place| start(app, place, Reach::Everything));
    add(app, steps.collect()).await
}

pub async fn plan(app: &App, places: Vec<ChannelPlace>, reach: Reach) -> Result<()> {
    add(app, places.into_iter().map(|place| start(app, place, reach)).collect()).await
}

/// The first step, with its job's key: one that waits does for a second one.
fn start(app: &App, place: ChannelPlace, reach: Reach) -> (String, Step) {
    let (after, name) = match reach {
        Reach::Kept => (first_kept(app.now()), "kept"),
        Reach::Everything => (MessageId::new(0), "everything"),
    };
    let step = Step { channel: place.id, parent: place.parent, after };
    (format!("{JOB}:{name}:{}", place.id), step)
}

async fn add(app: &App, steps: Vec<(String, Step)>) -> Result<()> {
    if steps.is_empty() {
        return Ok(());
    }
    let runs = steps
        .into_iter()
        .map(|(key, step)| {
            let payload = serde_json::to_value(&step)
                .map_err(|error| Error::internal("planning a comparison").caused_by(error))?;
            Ok((key, payload))
        })
        .collect::<Result<_>>()?;
    app.add_jobs(JOB, runs).await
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
                    plan_threads(app, step.channel).await.map(|()| None)
                }
                next => next,
            };
            match next {
                Ok(Some(after)) => step.after = after,
                Ok(None) => return Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    if is_listed(app, &step).await? {
                        return Err(error);
                    }
                    // The channel or thread is gone, and so must be what came from it.
                    app.services.store.changes().not_found(step.channel, app.now()).await?;
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
        add(app, vec![(format!("{JOB}:from:{}:{}", step.channel, step.after), step)]).await
    }
}

/// Whether Discord still lists the channel or thread. One "not found" alone can be a mistake.
async fn is_listed(app: &App, step: &Step) -> Result<bool> {
    let discord = &app.services.discord;
    let channels = discord.channels().await?;
    let has = |id| channels.iter().any(|channel| channel.id == id);
    Ok(match step.parent {
        // The list of channels never has threads.
        Some(parent) if has(parent) => {
            let threads = discord.threads(parent, Timestamp::UNIX_EPOCH).await?;
            threads.iter().any(|thread| thread.place.id == step.channel)
        }
        _ => has(step.channel),
    })
}

/// Reads the threads that began, or went on after more than 90 days, while Dobby did not hear it. The
/// others are compared anyway. Those that Dobby started are not remembered.
async fn plan_threads(app: &App, channel: ChannelId) -> Result<()> {
    let messages = app.services.store.messages();
    if !app.services.store.channels().remembered().await?.contains_key(&channel) {
        // Only a meeting's decision is known from here.
        return Ok(());
    }
    let since = app.now() - MESSAGES_KEPT;
    let known = messages.places_since(since).await?;
    let threads = app.services.discord.threads(channel, since).await?;
    let of_people = threads.iter().filter(|thread| !thread.is_dobbys).map(|thread| thread.place);
    let new = of_people.filter(|place| !known.contains(place)).collect();
    plan(app, new, Reach::Kept).await
}

/// Refuses a page that only looks as if something was deleted or emptied.
async fn check_that_it_can_be_read(
    app: &App,
    step: &Step,
    known: &[KnownMessage],
    page: &[PostedMessage],
    until: MessageId,
) -> Result<()> {
    // Without the permission to read the history, Discord sends an empty page and no error. Asking for
    // one message does give an error then. It also shows a page that has gaps.
    let on_page: HashSet<MessageId> = page.iter().map(|message| message.at.message).collect();
    if let Some(missing) =
        known.iter().find(|known| known.id <= until && !on_page.contains(&known.id))
    {
        let at = MessageRef { channel: step.channel, message: missing.id };
        if app.services.discord.message(at).await?.is_some() {
            return Err(Error::new(ErrorKind::Unavailable, "comparing: the history has gaps"));
        }
    }
    // Without the permission to read what people write, all texts come empty.
    let had_words = |message: &PostedMessage| {
        let fingerprint = Fingerprint::of(message);
        known.iter().any(|known| {
            known.id == message.at.message
                && known.has_words
                && known.fingerprint.as_ref() == Some(&fingerprint)
        })
    };
    if page.iter().all(|message| message.content.expose().is_empty()) && page.iter().any(had_words)
    {
        return Err(Error::new(ErrorKind::Unavailable, "comparing: the texts came empty"));
    }
    Ok(())
}

/// Compares one page and returns where the next one starts, or `None` at the end.
async fn compare_page(app: &App, step: &Step) -> Result<Option<MessageId>> {
    let (store, discord, now) = (&app.services.store, &app.services.discord, app.now());
    let remembered = store.channels().remembered().await?;
    if !remembered.contains_key(&step.parent.unwrap_or(step.channel)) {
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
        // The limit can cut between two rows of the last message, so that one is left for the next step.
        until = until.min(MessageId::new(last.id.get().saturating_sub(1)));
    }
    check_that_it_can_be_read(app, step, &known, &page, until).await?;

    let found: HashMap<MessageId, Fingerprint> =
        page.iter().map(|message| (message.at.message, Fingerprint::of(message))).collect();
    let mut changes = Vec::new();
    for known in known.iter().filter(|known| known.id <= until) {
        let at = MessageRef { channel: step.channel, message: known.id };
        let is_same = found.get(&known.id).is_some_and(|now_says| {
            // The version of a task's source is not known.
            known.fingerprint.as_ref().is_none_or(|then| then == now_says)
        });
        if !is_same {
            // Also one that the page lacks: `Edited` hides it and then asks Discord for it alone. As
            // `Deleted`, one bad page would take along what is still there.
            changes.push(MessageChange::Edited(at));
        }
    }
    // One message can be known in more than one way.
    changes.dedup();
    if !changes.is_empty() {
        tracing::info!(count = changes.len(), "found changes that Dobby had not heard of");
        store.changes().begin(changes, now).await?;
    }
    // One without words is stored again, in case Discord did not send them the first time.
    let stored: HashSet<MessageId> =
        known.iter().filter(|known| known.has_words).map(|known| known.id).collect();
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
    let mut known = messages.known(step.channel, step.after, KNOWN).await?;
    // One message can be known in more than one way, and all of them belong to the same step.
    let mut ids: Vec<MessageId> = known.iter().map(|known| known.id).collect();
    ids.dedup();
    let next = ids.get(SINGLE - 1).copied();
    known.retain(|known| next.is_none_or(|last| known.id <= last));
    let mut changes = Vec::new();
    for known in &known {
        let at = MessageRef { channel: step.channel, message: known.id };
        let Some(message) = app.services.discord.message(at).await? else {
            changes.push(MessageChange::Deleted(at));
            continue;
        };
        let now_says = Fingerprint::of(&message);
        if known.fingerprint.as_ref().is_some_and(|then| *then != now_says) {
            changes.push(MessageChange::Edited(at));
        }
    }
    changes.dedup();
    if !changes.is_empty() {
        app.services.store.changes().begin(changes, app.now()).await?;
    }
    let until = next.unwrap_or(MessageId::new(i64::MAX.unsigned_abs()));
    messages.checked(step.channel, step.after, until).await?;
    Ok(next)
}
