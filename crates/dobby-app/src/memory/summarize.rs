//! Summaries and decisions, made in batches once a channel is quiet.

use super::{
    grouping::{PAUSE, conversations},
    sources::{Quote, Sources, object, one_line, quotes_schema},
};
use crate::{
    App,
    agent::{self, Extraction},
    jobs::JobHandler,
};
use async_trait::async_trait;
use dobby_core::{
    ErrorKind, Result,
    ids::{ChannelId, DecisionId, MessageId},
    redaction::Audience,
};
use dobby_store::{
    ClaimedJob, Decision, DecisionStatus, Fingerprint, NewClaim, NewDecision, NewTopic, Quiet,
    StoredMessage,
};
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

pub const JOB: &str = "memory_summarize";
/// A channel that never goes quiet is summarized after this long.
const LONGEST_WAIT: SignedDuration = SignedDuration::from_hours(6);
/// Conversations in one run.
const MAX_CONVERSATIONS: usize = 40;
/// No other one begins after this long. A run may take five minutes, and the next one goes on.
const LONGEST_RUN: Duration = Duration::from_secs(3 * 60);
/// After a failure of its own, a conversation waits this long for its second and last try.
const NEXT_TRY: SignedDuration = SignedDuration::from_hours(6);
/// Tries are forgotten after this long, such as those of messages that were deleted.
const TRIES_KEPT: SignedDuration = SignedDuration::from_hours(7 * 24);
/// With less than this there is nothing to sum up, as in "ok", so the model is not asked.
const MIN_CHARS: usize = 12;
const READ_AT_ONCE: u32 = 500;
/// Earlier decisions that a new one is compared with.
const OPEN_DECISIONS: u32 = 40;
const MAX_TITLE_CHARS: usize = 100;

const PROMPT: &str = "\
You keep the memory of a student club's Discord server. The sources are messages from one channel, \
oldest first.
Sort what matters into topics, usually one or two. For each topic write a short title and at most \
five claims: single plain sentences with names, dates and numbers, about what was said, planned or \
done. Leave out greetings, jokes and small talk. If nothing matters, return no topics.
List a decision only if people settled or proposed something: what it is about, what was chosen, and \
whether it is decided, proposed or unclear.
Every claim and decision names its sources by number, each with an exact quote copied from it, long \
enough to prove it.";

const SUMMARY: Extraction =
    Extraction { name: "summary", instructions: PROMPT, schema: summary_schema, max_tokens: 2000 };

const SAME_PROMPT: &str = "\
The sources are decisions of a student club.
Return the pairs of numbers that settle exactly the same question, so that the later one replaces the \
earlier one, such as two dates for the same event. If you are not sure, leave the pair out.";

const SAME_MATTER: Extraction = Extraction {
    name: "same_matter",
    instructions: SAME_PROMPT,
    schema: same_schema,
    max_tokens: 2000,
};

#[derive(Deserialize)]
struct Written {
    topics: Vec<WrittenTopic>,
}

#[derive(Deserialize)]
struct WrittenTopic {
    title: String,
    claims: Vec<WrittenClaim>,
    decisions: Vec<WrittenDecision>,
}

#[derive(Deserialize)]
struct WrittenClaim {
    text: String,
    sources: Vec<Quote>,
}

#[derive(Deserialize)]
struct WrittenDecision {
    subject: String,
    value: String,
    status: DecisionStatus,
    sources: Vec<Quote>,
}

#[derive(Deserialize)]
struct Same {
    pairs: Vec<[usize; 2]>,
}

/// Remembers the conversations that did not work, by their first message. A restart may forget it.
#[derive(Default)]
pub struct Summarize(Mutex<HashMap<MessageId, Try>>);

#[derive(Clone, Copy)]
struct Try {
    at: Timestamp,
    ended: Ended,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// Noted before asking. If it is still there in the next run, this one took too long.
    Not,
    /// The model seemed away.
    Away,
    /// The model could do nothing with this conversation.
    Failed { was_cut_off: bool },
}

/// What one run did so far.
struct Run {
    now: Timestamp,
    started: Instant,
    left: usize,
    /// The model gave an answer that can be used.
    has_worked: bool,
}

impl Summarize {
    fn tries(&self) -> MutexGuard<'_, HashMap<MessageId, Try>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn last_try(&self, conversation: &[StoredMessage]) -> Option<Try> {
        self.tries().get(&first(conversation)?).copied()
    }

    /// New conversations first. One that did not work before comes last, so it holds up no other.
    async fn summarize_waiting(&self, app: &App, run: &mut Run) -> Result<()> {
        let messages = app.services.store.messages();
        let mut again = Vec::new();
        for place in messages.to_summarize(run.now - PAUSE, run.now - LONGEST_WAIT).await? {
            let waiting = messages.unsummarized(place.channel, READ_AT_ONCE).await?;
            for conversation in conversations(waiting) {
                if let Some(before) = self.last_try(&conversation) {
                    let waited = run.now.duration_since(before.at);
                    if before.ended == Ended::Away || waited >= NEXT_TRY {
                        again.push((before, place, conversation));
                    }
                } else if !self.summarize_one(app, place, &conversation, run).await? {
                    return Ok(());
                }
            }
        }
        again.sort_by_key(|(before, ..)| before.at);
        for (before, place, conversation) in again {
            let was_cut_off = before.ended == Ended::Failed { was_cut_off: true };
            // A shorter text has a shorter answer.
            let middle = if was_cut_off { conversation.len() / 2 } else { 0 };
            let (one, other) = conversation.split_at(middle);
            for part in [one, other].into_iter().filter(|part| !part.is_empty()) {
                if !self.summarize_one(app, place, part, run).await? {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Returns whether the run can go on. What did not work stays where it is and waits.
    async fn summarize_one(
        &self,
        app: &App,
        place: Quiet,
        conversation: &[StoredMessage],
        run: &mut Run,
    ) -> Result<bool> {
        let Some(first) = first(conversation) else { return Ok(true) };
        let size = |message: &StoredMessage| message.content.expose().trim().chars().count();
        if conversation.iter().map(size).sum::<usize>() < MIN_CHARS {
            return store(app, place, conversation, vec![]).await.map(|()| true);
        }
        if run.left == 0 || run.started.elapsed() >= LONGEST_RUN {
            return Ok(false);
        }
        run.left -= 1;
        let before = self.tries().insert(first, Try { at: run.now, ended: Ended::Not });
        let error = match write(app, place.channel, conversation).await {
            Ok(topics) => {
                run.has_worked = true;
                self.tries().remove(&first);
                return store(app, place, conversation, topics).await.map(|()| true);
            }
            Err(error) => error,
        };
        let is_away = is_model_away(error.kind()) && !agent::is_unusable(&error);
        // An endpoint that breaks at this text each time also seems to be away.
        let is_its_own = !is_away || (run.has_worked && before.is_some());
        tracing::warn!(%error, is_away, "a conversation could not be summarized; it waits");
        let failed = |before: Try| matches!(before.ended, Ended::Failed { .. });
        if is_its_own && before.is_some_and(failed) {
            // Its messages can still be found.
            tracing::warn!("giving up on a conversation after its second try");
            store(app, place, conversation, vec![]).await?;
            self.tries().remove(&first);
            return Ok(!is_away);
        }
        let was_cut_off = agent::is_cut_off(&error);
        let ended = if is_its_own { Ended::Failed { was_cut_off } } else { Ended::Away };
        self.tries().insert(first, Try { at: run.now, ended });
        Ok(!is_away)
    }
}

#[async_trait]
impl JobHandler for Summarize {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let now = app.now();
        self.tries().retain(|_, one| now.duration_since(one.at) < TRIES_KEPT);
        let started = Instant::now();
        let mut run = Run { now, started, left: MAX_CONVERSATIONS, has_worked: false };
        self.summarize_waiting(app, &mut run).await
    }
}

fn first(conversation: &[StoredMessage]) -> Option<MessageId> {
    conversation.first().map(|message| message.at.message)
}

fn has_words(message: &StoredMessage) -> bool {
    !message.content.expose().trim().is_empty()
}

/// What the model was given, as it was then.
fn read(conversation: &[StoredMessage]) -> Vec<(MessageId, Fingerprint)> {
    let of = |message: &StoredMessage| (message.at.message, message.fingerprint.clone());
    conversation.iter().map(of).collect()
}

pub fn is_model_away(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Unavailable
            | ErrorKind::Timeout
            | ErrorKind::RateLimited
            | ErrorKind::Unsure
            | ErrorKind::NotConfigured
            | ErrorKind::NotBuilt
    )
}

/// With no topics, notes that there was nothing worth keeping.
async fn store(
    app: &App,
    place: Quiet,
    conversation: &[StoredMessage],
    topics: Vec<NewTopic>,
) -> Result<()> {
    let topics_of = app.services.store.topics();
    let added = topics_of.add(place, read(conversation), topics, app.now()).await?;
    let Some(decisions) = added else {
        tracing::info!("messages changed while they were summarized; trying again later");
        return Ok(());
    };
    if let Err(error) = close_replaced(app, place.channel, &decisions).await {
        // Then an answer shows both, with their dates.
        tracing::warn!(%error, "decisions could not be compared");
    }
    Ok(())
}

/// Asks the model, and keeps only what it proves.
async fn write(
    app: &App,
    channel: ChannelId,
    conversation: &[StoredMessage],
) -> Result<Vec<NewTopic>> {
    let conversation: Vec<&StoredMessage> =
        conversation.iter().filter(|message| has_words(message)).collect();
    // Whoever can see the summary can see the channel.
    let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(channel))?;
    for message in &conversation {
        let sent_at = message.sent_at.strftime("%Y-%m-%d %H:%M UTC");
        let about = format!("{}, {sent_at}", message.author_name.expose());
        sources.add(&about, message.content.expose())?;
    }
    let written = sources.ask::<Written>(app, &SUMMARY, None).await?;
    Ok(check(&sources, &conversation, written))
}

fn summary_schema() -> Value {
    let claim = object(&json!({"text": {"type": "string"}, "sources": quotes_schema()}));
    let decision = object(&json!({
        "subject": {"type": "string"},
        "value": {"type": "string"},
        "status": {"enum": ["decided", "proposed", "unclear"]},
        "sources": quotes_schema(),
    }));
    let topic = object(&json!({
        "title": {"type": "string"},
        "claims": {"type": "array", "items": claim},
        "decisions": {"type": "array", "items": decision},
    }));
    object(&json!({"topics": {"type": "array", "items": topic}}))
}

fn same_schema() -> Value {
    let pair = json!({"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2});
    object(&json!({"pairs": {"type": "array", "items": pair}}))
}

fn check(
    sources: &Sources<'_>,
    conversation: &[&StoredMessage],
    written: Written,
) -> Vec<NewTopic> {
    let ids = |indexes: Vec<usize>| -> Vec<MessageId> {
        indexes.into_iter().map(|index| conversation[index].at.message).collect()
    };
    let (mut topics, mut dropped) = (Vec::new(), 0);
    for topic in written.topics {
        let stated = topic.claims.len() + topic.decisions.len();
        let mut claims: Vec<NewClaim> = topic
            .claims
            .iter()
            .filter_map(|claim| sources.check(&claim.text, &claim.sources))
            .map(|(text, indexes)| NewClaim { text: text.into(), sources: ids(indexes) })
            .collect();
        let decisions: Vec<NewDecision> = topic
            .decisions
            .iter()
            .filter_map(|decision| {
                let (value, indexes) = sources.check(&decision.value, &decision.sources)?;
                let (subject, _) = sources.check(&decision.subject, &decision.sources)?;
                Some(NewDecision {
                    subject: subject.into(),
                    value: value.into(),
                    status: decision.status,
                    sources: ids(indexes),
                })
            })
            .collect();
        dropped += stated - claims.len() - decisions.len();
        if claims.is_empty() {
            claims.extend(decisions.iter().map(|decision| NewClaim {
                text: format!("{}: {}", decision.subject.expose(), decision.value.expose()).into(),
                sources: decision.sources.clone(),
            }));
        }
        if claims.is_empty() {
            continue;
        }
        let title = one_line(&topic.title);
        let is_good = !title.is_empty() && title.chars().count() <= MAX_TITLE_CHARS;
        let title = if is_good { title } else { "Conversation".into() };
        topics.push(NewTopic { title: title.into(), claims, decisions });
    }
    if dropped > 0 {
        tracing::info!(dropped, "left out statements without proof");
    }
    topics
}

/// Finds earlier decisions of the same channel that a new one replaces. The model only names
/// numbers, so nothing it reads here gets into a summary.
async fn close_replaced(app: &App, channel: ChannelId, new: &[DecisionId]) -> Result<()> {
    if new.is_empty() {
        return Ok(());
    }
    let store = app.services.store.decisions();
    let open: Vec<Decision> = store.open_in(channel, OPEN_DECISIONS).await?;
    if open.len() < 2 {
        return Ok(());
    }
    let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(channel))?;
    for decision in &open {
        let about = decision.decided_at.strftime("%Y-%m-%d").to_string();
        let text = format!("{}: {}", decision.subject.expose(), decision.value.expose());
        sources.add(&about, &text)?;
    }
    let Same { pairs } = sources.ask(app, &SAME_MATTER, None).await?;
    for [one, other] in pairs {
        let find = |number: usize| number.checked_sub(1).and_then(|index| open.get(index));
        let (Some(one), Some(other)) = (find(one), find(other)) else { continue };
        // Only a decision settles something, and only about what is new.
        let settled = |decision: &Decision| decision.status == DecisionStatus::Decided;
        if (new.contains(&one.id) || new.contains(&other.id)) && settled(one) && settled(other) {
            store.same_matter(one.id, other.id).await?;
        }
    }
    Ok(())
}
