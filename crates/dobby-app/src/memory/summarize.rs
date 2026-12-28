//! Summaries and decisions, made in batches once a channel is quiet.

use super::{
    budget::{self, Budget, Work},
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
    ids::{DecisionId, MessageId},
    redaction::Audience,
};
use dobby_store::{
    ClaimedJob, Decision, DecisionStatus, Fingerprint, NewClaim, NewDecision, NewJob, NewTopic,
    Quiet, StoredMessage,
};
use jiff::{SignedDuration, Timestamp, civil::Date};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

pub const JOB: &str = "memory_summarize";
/// Goes on a minute after a run that had to stop, until nothing is left.
pub const MORE: &str = "memory_summarize_more";
const PAUSE_BETWEEN_RUNS: SignedDuration = SignedDuration::from_mins(1);
/// A channel that never goes quiet is summarized after this long.
const LONGEST_WAIT: SignedDuration = SignedDuration::from_hours(6);
/// Conversations in one run.
const MAX_CONVERSATIONS: usize = 40;
/// No other one begins after this long, so that the last one has time.
const LAST_START: Duration = Duration::from_secs(2 * 60);
/// A run stops itself after this long. At five minutes its runner would, and nothing could go on.
const LONGEST_RUN: Duration = Duration::from_secs(270);
/// Runs in a row that only waited for the model, before the next one waits for the hour. Together they
/// last longer than the ten minutes in which an endpoint may wake up.
const SLOW_RUNS: u8 = 3;
/// After a failure of its own, a conversation waits this long for its second and last try.
const NEXT_TRY: SignedDuration = SignedDuration::from_hours(6);
/// Tries are forgotten after this long, such as those of messages that were deleted.
const TRIES_KEPT: SignedDuration = SignedDuration::from_hours(7 * 24);
/// With less than this there is nothing to sum up, as in "ok", so the model is not asked.
const MIN_CHARS: usize = 12;
/// After an edit or a deletion, a conversation is summarized again. The next time is only after this long.
const REBUILD_AGAIN: SignedDuration = SignedDuration::from_hours(24);
/// Messages of one place: the oldest that wait, and as many of the newest.
const READ_OF_EACH_END: u32 = 250;
/// Conversations, likewise. Together a little more than [`MAX_CONVERSATIONS`].
const KEPT_OF_EACH_END: usize = MAX_CONVERSATIONS / 2 + 1;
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

/// Handles [`JOB`] and [`MORE`]; a clone shares what it knows.
#[derive(Clone, Default)]
pub struct Summarize(Arc<Mutex<Known>>);

/// A restart may forget it.
#[derive(Default)]
struct Known {
    /// The conversations that did not work, by their first message.
    tries: HashMap<MessageId, Try>,
    /// What the model is asked about now, and how that ended before.
    asking: Option<(MessageId, Option<Try>)>,
    /// The model gave an answer since the hourly run began.
    has_worked: bool,
    /// Runs in a row that only waited for the model.
    slow_runs: u8,
    /// The last day on which the log said that a limit was reached.
    limit_noted: Option<Date>,
    /// Counts the conversations the model was asked about. When it is slow, a run has only one or two, so
    /// the next run goes on with the turns.
    turn: usize,
}

#[derive(Clone, Copy)]
struct Try {
    at: Timestamp,
    ended: Ended,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// Noted before asking, and it stays if the run broke or all slow runs waited for this one.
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
    has_stored: bool,
    /// Conversations that wait for another day.
    over_limit: usize,
}

/// How a run goes on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    /// With the next conversation, or there is none left.
    On,
    /// Its time or number is used up.
    InAMinute,
    /// The model seems away.
    InAnHour,
}

impl Summarize {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn last_try(&self, conversation: &[StoredMessage]) -> Option<Try> {
        self.known().tries.get(&first(conversation)?).copied()
    }

    /// In turns the conversation that waited longest and the newest one, so that a long backlog doesn't hold
    /// up what is said now. One that did not work before comes after every four of them: it may stop the
    /// run, but must not wait behind a backlog either. What is over the day's [`Budget`] waits.
    async fn summarize_waiting(&self, app: &App, run: &mut Run) -> Result<Next> {
        let messages = app.services.store.messages();
        let budget = Budget::today(app).await?;
        let rebuilt_before = run.now - REBUILD_AGAIN;
        let (mut new, mut again, mut is_all) = (Vec::new(), Vec::new(), true);
        let places =
            messages.to_summarize(run.now - PAUSE, run.now - LONGEST_WAIT, rebuilt_before).await?;
        for place in places {
            let waiting =
                messages.unsummarized(place.channel, rebuilt_before, READ_OF_EACH_END).await?;
            let half = READ_OF_EACH_END as usize;
            let is_whole = waiting.len() < 2 * half;
            is_all &= is_whole;
            // Between the two halves there can be more messages, also of the conversations there.
            let middle = if is_whole { None } else { waiting.get(half - 1..=half) };
            let middle: Vec<_> = middle.into_iter().flatten().map(|one| one.at.message).collect();
            for conversation in conversations(waiting) {
                if conversation.iter().any(|message| middle.contains(&message.at.message)) {
                    continue;
                }
                if !is_small(&conversation) && !budget.allows(work(place, &conversation)) {
                    run.over_limit += 1;
                } else if let Some(before) = self.last_try(&conversation) {
                    let waited = run.now.duration_since(before.at);
                    if before.ended == Ended::Away || waited >= NEXT_TRY {
                        again.push((before, place, conversation));
                    }
                } else if !goes_on(&conversation, run.now) {
                    new.push((place, conversation));
                }
            }
            // More than one run can do, so that it notices. The text of others need not be held.
            new.sort_by_key(|(_, conversation)| first(conversation));
            if new.len() > 2 * KEPT_OF_EACH_END {
                new.drain(KEPT_OF_EACH_END..new.len() - KEPT_OF_EACH_END);
                is_all = false;
            }
        }
        again.sort_by_key(|(before, ..)| before.at);
        let (mut new, mut again) = (VecDeque::from(new), VecDeque::from(again));
        loop {
            let turn = self.known().turn;
            let next = if (turn % 5 == 4 || new.is_empty())
                && let Some((before, place, conversation)) = again.pop_front()
            {
                self.try_again(app, before, place, &conversation, run).await?
            } else {
                let one = if turn.is_multiple_of(2) { new.pop_front() } else { new.pop_back() };
                let Some((place, conversation)) = one else { break };
                self.summarize_one(app, place, &conversation, run).await?
            };
            if next != Next::On {
                return Ok(next);
            }
        }
        // Only if this run made room: the next one reads the same messages otherwise.
        Ok(if is_all || !run.has_stored { Next::On } else { Next::InAMinute })
    }

    async fn try_again(
        &self,
        app: &App,
        before: Try,
        place: Quiet,
        conversation: &[StoredMessage],
        run: &mut Run,
    ) -> Result<Next> {
        let was_cut_off = before.ended == Ended::Failed { was_cut_off: true };
        // A shorter text has a shorter answer.
        let middle = if was_cut_off { conversation.len() / 2 } else { 0 };
        let (one, other) = conversation.split_at(middle);
        for part in [one, other].into_iter().filter(|part| !part.is_empty()) {
            let next = self.summarize_one(app, place, part, run).await?;
            if next != Next::On {
                return Ok(next);
            }
        }
        Ok(Next::On)
    }

    /// Once a day is enough.
    async fn note_limit(&self, app: &App, over_limit: usize) -> Result<()> {
        let day = budget::day(app).await?;
        if over_limit > 0 && self.known().limit_noted.replace(day) != Some(day) {
            tracing::warn!(
                conversations = over_limit,
                "a daily limit for summaries is reached; the rest waits"
            );
        }
        Ok(())
    }

    /// What did not work stays where it is and waits.
    async fn summarize_one(
        &self,
        app: &App,
        place: Quiet,
        conversation: &[StoredMessage],
        run: &mut Run,
    ) -> Result<Next> {
        let Some(first) = first(conversation) else { return Ok(Next::On) };
        if is_small(conversation) {
            run.has_stored |= store(app, place, conversation, vec![]).await?;
            return Ok(Next::On);
        }
        if run.left == 0 || run.started.elapsed() >= LAST_START {
            return Ok(Next::InAMinute);
        }
        if !Budget::today(app).await?.allows(work(place, conversation)) {
            run.over_limit += 1;
            return Ok(Next::On);
        }
        run.left -= 1;
        let before = {
            let mut known = self.known();
            let before = known.tries.insert(first, Try { at: run.now, ended: Ended::Not });
            known.asking = Some((first, before));
            known.turn += 1;
            before
        };
        let written = write(app, place, conversation).await;
        self.known().asking = None;
        let error = match written {
            Ok(topics) => {
                run.has_worked = true;
                {
                    let mut known = self.known();
                    (known.has_worked, known.slow_runs) = (true, 0);
                }
                // The try stays noted until this worked, so that an error here holds up no other.
                run.has_stored |= store(app, place, conversation, topics).await?;
                self.known().tries.remove(&first);
                return Ok(Next::On);
            }
            Err(error) => error,
        };
        let is_away = is_model_away(error.kind()) && !agent::is_unusable(&error);
        // An endpoint that breaks at this text each time also seems to be away.
        let is_its_own = !is_away || (run.has_worked && before.is_some());
        let next = if is_away { Next::InAnHour } else { Next::On };
        tracing::warn!(%error, is_away, "a conversation could not be summarized; it waits");
        let failed = |before: Try| matches!(before.ended, Ended::Failed { .. });
        if is_its_own && before.is_some_and(failed) {
            // Its messages can still be found.
            tracing::warn!("giving up on a conversation after its second try");
            run.has_stored |= store(app, place, conversation, vec![]).await?;
            self.known().tries.remove(&first);
            return Ok(next);
        }
        let was_cut_off = agent::is_cut_off(&error);
        let ended = if is_its_own { Ended::Failed { was_cut_off } } else { Ended::Away };
        self.known().tries.insert(first, Try { at: run.now, ended });
        Ok(next)
    }

    /// After a run whose time was over. The model may still be waking up, or it can't cope with the
    /// conversation it had.
    fn note_slow_run(&self, now: Timestamp) -> Next {
        let mut known = self.known();
        known.slow_runs = known.slow_runs.saturating_add(1);
        let is_last = known.slow_runs >= SLOW_RUNS;
        if let Some((first, before)) = known.asking.take() {
            let ended = if known.has_worked && before.is_some() {
                Ended::Failed { was_cut_off: false }
            } else if is_last {
                Ended::Not
            } else {
                Ended::Away
            };
            known.tries.insert(first, Try { at: now, ended });
        }
        tracing::warn!(is_last, "summarizing took too long");
        if is_last { Next::InAnHour } else { Next::InAMinute }
    }
}

#[async_trait]
impl JobHandler for Summarize {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()> {
        let now = app.now();
        {
            let mut known = self.known();
            known.tries.retain(|_, one| now.duration_since(one.at) < TRIES_KEPT);
            known.asking = None;
            if job.name == JOB {
                (known.has_worked, known.slow_runs) = (false, 0);
            }
        }
        let (started, left) = (Instant::now(), MAX_CONVERSATIONS);
        let mut run =
            Run { now, started, left, has_worked: false, has_stored: false, over_limit: 0 };
        let work = tokio::time::timeout(LONGEST_RUN, self.summarize_waiting(app, &mut run)).await;
        self.note_limit(app, run.over_limit).await?;
        let next = work.unwrap_or_else(|_| Ok(self.note_slow_run(now)))?;
        if next == Next::InAMinute { go_on(app).await } else { Ok(()) }
    }
}

/// At most one such run waits, also when the hourly one comes in between.
async fn go_on(app: &App) -> Result<()> {
    let now = app.now();
    let run = NewJob {
        name: MORE,
        key: MORE.to_owned(),
        occurrence: now,
        run_at: now + PAUSE_BETWEEN_RUNS,
        payload: Value::Null,
        max_attempts: 1,
    };
    app.services.store.jobs().add_unless_waiting(vec![run]).await
}

fn first(conversation: &[StoredMessage]) -> Option<MessageId> {
    conversation.first().map(|message| message.at.message)
}

fn work(place: Quiet, conversation: &[StoredMessage]) -> Work {
    let is_rebuild = conversation.iter().any(|message| message.is_rebuild);
    Work { channel: place.main, is_rebuild }
}

/// In a channel with a backlog, the newest conversation can be one that isn't over.
fn goes_on(conversation: &[StoredMessage], now: Timestamp) -> bool {
    let is_after = |message: Option<&StoredMessage>, time: SignedDuration| {
        message.is_some_and(|message| message.sent_at > now - time)
    };
    is_after(conversation.last(), PAUSE) && is_after(conversation.first(), LONGEST_WAIT)
}

/// Then there is nothing to sum up, and the model is not asked.
fn is_small(conversation: &[StoredMessage]) -> bool {
    let size = |message: &StoredMessage| message.content.expose().trim().chars().count();
    conversation.iter().map(size).sum::<usize>() < MIN_CHARS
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

/// With no topics, notes that there was nothing worth keeping. Returns false if the messages changed
/// meanwhile, and wait again.
async fn store(
    app: &App,
    place: Quiet,
    conversation: &[StoredMessage],
    topics: Vec<NewTopic>,
) -> Result<bool> {
    let topics_of = app.services.store.topics();
    let added = topics_of.add(place, read(conversation), topics, app.now()).await?;
    let Some(decisions) = added else {
        tracing::info!("messages changed while they were summarized; trying again later");
        return Ok(false);
    };
    if let Err(error) = close_replaced(app, place, work(place, conversation), &decisions).await {
        // Then an answer shows both, with their dates.
        tracing::warn!(%error, "decisions could not be compared");
    }
    Ok(true)
}

/// Asks the model, and keeps only what it proves.
async fn write(app: &App, place: Quiet, conversation: &[StoredMessage]) -> Result<Vec<NewTopic>> {
    let work = work(place, conversation);
    let conversation: Vec<&StoredMessage> =
        conversation.iter().filter(|message| has_words(message)).collect();
    // Whoever can see the summary can see the channel.
    let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(place.channel))?;
    for message in &conversation {
        let sent_at = message.sent_at.strftime("%Y-%m-%d %H:%M UTC");
        let about = format!("{}, {sent_at}", message.author_name.expose());
        sources.add(&about, message.content.expose())?;
    }
    let written = sources.ask_counted::<Written>(app, &SUMMARY, work).await?;
    Ok(check(&sources, &conversation, written))
}

fn summary_schema() -> Value {
    let claim = object(&json!({"text": {"type": "string"}, "sources": quotes_schema()}));
    let decision = object(&json!({
        "subject": {"type": "string"},
        "value": {"type": "string"},
        "status": {"type": "string", "enum": ["decided", "proposed", "unclear"]},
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
async fn close_replaced(app: &App, place: Quiet, work: Work, new: &[DecisionId]) -> Result<()> {
    if new.is_empty() {
        return Ok(());
    }
    let store = app.services.store.decisions();
    let open: Vec<Decision> = store.open_in(place.channel, OPEN_DECISIONS).await?;
    if open.len() < 2 {
        return Ok(());
    }
    let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(place.channel))?;
    for decision in &open {
        let about = decision.decided_at.strftime("%Y-%m-%d").to_string();
        let text = format!("{}: {}", decision.subject.expose(), decision.value.expose());
        sources.add(&about, &text)?;
    }
    let Same { pairs } = sources.ask_counted(app, &SAME_MATTER, work).await?;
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
