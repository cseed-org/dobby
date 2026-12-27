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
};

pub const JOB: &str = "memory_summarize";
/// A channel that never goes quiet is summarized after this long.
const LONGEST_WAIT: SignedDuration = SignedDuration::from_hours(6);
/// Requests in one run. A run may take five minutes; the next one goes on.
const MAX_CONVERSATIONS: usize = 8;
/// Requests an hour for the same message: each edit asks for a new summary of its conversation.
const MAX_AN_HOUR: usize = 3;
/// After an answer that was no use, the conversation waits this long for the next try.
const NEXT_TRY: SignedDuration = SignedDuration::from_hours(6);
/// If one is still no use after this long, it is the conversation and not the model's bad day.
const GIVE_UP: SignedDuration = SignedDuration::from_hours(24);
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

/// Remembers what it asked the model. A restart may forget it.
#[derive(Default)]
pub struct Summarize(Mutex<Asked>);

#[derive(Default)]
struct Asked {
    /// When each message went to the model in the last hour.
    recent: HashMap<MessageId, Vec<Timestamp>>,
    /// The first and last answer that was no use, by the first message of the conversation.
    unusable: HashMap<MessageId, (Timestamp, Timestamp)>,
}

/// What one run found out.
#[derive(Default)]
struct Run {
    /// The model gave an answer that can be used.
    has_worked: bool,
    unusable: Vec<(Quiet, Vec<StoredMessage>)>,
}

impl Summarize {
    fn state(&self) -> MutexGuard<'_, Asked> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn forget_old(&self, now: Timestamp) {
        let mut asked = self.state();
        asked.recent.retain(|_, times| {
            times.retain(|time| now.duration_since(*time) < SignedDuration::from_hours(1));
            !times.is_empty()
        });
        // Edited or deleted ones are never asked about again.
        asked.unusable.retain(|_, (_, last)| now.duration_since(*last) < GIVE_UP * 7);
    }

    fn may_ask(&self, conversation: &[StoredMessage], now: Timestamp) -> bool {
        let asked = self.state();
        let waits = first(conversation)
            .and_then(|first| asked.unusable.get(&first))
            .is_some_and(|(_, last)| now.duration_since(*last) < NEXT_TRY);
        !waits
            && conversation.iter().all(|message| {
                let times = asked.recent.get(&message.at.message);
                times.is_none_or(|times| times.len() < MAX_AN_HOUR)
            })
    }

    fn asked(&self, conversation: &[StoredMessage], now: Timestamp, is_usable: bool) {
        let mut asked = self.state();
        for message in conversation {
            asked.recent.entry(message.at.message).or_default().push(now);
        }
        let Some(first) = first(conversation) else { return };
        if is_usable {
            asked.unusable.remove(&first);
        } else {
            asked.unusable.entry(first).or_insert((now, now)).1 = now;
        }
    }

    async fn summarize_waiting(&self, app: &App, now: Timestamp, run: &mut Run) -> Result<()> {
        let messages = app.services.store.messages();
        let mut left = MAX_CONVERSATIONS;
        for place in messages.to_summarize(now - PAUSE, now - LONGEST_WAIT).await? {
            let waiting = messages.unsummarized(place.channel, READ_AT_ONCE).await?;
            for conversation in conversations(waiting) {
                if left == 0 {
                    return Ok(());
                }
                if !self.may_ask(&conversation, now) {
                    // It waits, and does not hold up the others.
                    continue;
                }
                left -= 1;
                match summarize(app, place, &conversation).await {
                    Err(error) if agent::is_unusable(&error) => {
                        tracing::warn!(%error, "a summary could not be read; its messages wait");
                        self.asked(&conversation, now, false);
                        run.unusable.push((place, conversation));
                    }
                    // The messages stay where they are, and the next run tries again.
                    Err(error) if is_model_away(error.kind()) => {
                        tracing::warn!(%error, "no summaries now: the model can't be used");
                        return Ok(());
                    }
                    ended => {
                        self.asked(&conversation, now, true);
                        ended?;
                        run.has_worked |= conversation.iter().any(has_words);
                    }
                }
            }
        }
        Ok(())
    }

    /// Notes the conversations that the model can do nothing with as not worth keeping. Their messages
    /// can still be found. An answer that was no use can also be the model's fault, so this needs
    /// another conversation that worked, or a second try on another day.
    async fn give_up(&self, app: &App, now: Timestamp, run: Run) -> Result<()> {
        for (place, conversation) in run.unusable {
            let Some(first) = first(&conversation) else { continue };
            let since = self.state().unusable.get(&first).map(|(since, _)| *since);
            let is_old = since.is_some_and(|since| now.duration_since(since) >= GIVE_UP);
            if run.has_worked || is_old {
                app.services.store.topics().add(place, read(&conversation), vec![], now).await?;
                self.state().unusable.remove(&first);
            }
        }
        Ok(())
    }
}

#[async_trait]
impl JobHandler for Summarize {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let now = app.now();
        self.forget_old(now);
        let mut run = Run::default();
        let ended = self.summarize_waiting(app, now, &mut run).await;
        self.give_up(app, now, run).await?;
        ended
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

async fn summarize(app: &App, place: Quiet, conversation: &[StoredMessage]) -> Result<()> {
    let channel = place.channel;
    let with_words: Vec<&StoredMessage> =
        conversation.iter().filter(|message| has_words(message)).collect();
    let topics =
        if with_words.is_empty() { vec![] } else { write(app, channel, &with_words).await? };
    let added =
        app.services.store.topics().add(place, read(conversation), topics, app.now()).await?;
    let Some(decisions) = added else {
        tracing::info!("messages changed while they were summarized; trying again later");
        return Ok(());
    };
    if let Err(error) = close_replaced(app, channel, &decisions).await {
        // Then an answer shows both, with their dates.
        tracing::warn!(%error, "decisions could not be compared");
    }
    Ok(())
}

/// Asks the model, and keeps only what it proves.
async fn write(
    app: &App,
    channel: ChannelId,
    conversation: &[&StoredMessage],
) -> Result<Vec<NewTopic>> {
    // Whoever can see the summary can see the channel.
    let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(channel))?;
    for message in conversation {
        let sent_at = message.sent_at.strftime("%Y-%m-%d %H:%M UTC");
        let about = format!("{}, {sent_at}", message.author_name.expose());
        sources.add(&about, message.content.expose())?;
    }
    let written = sources.ask::<Written>(app, &SUMMARY, None).await?;
    Ok(check(&sources, conversation, written))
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
