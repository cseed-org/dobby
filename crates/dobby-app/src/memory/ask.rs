//! Answering a question from what Dobby remembers. Every sentence of an answer quotes a source that
//! was really found; without one, Dobby says that it doesn't know.

use super::{
    audience,
    links::Links,
    sources::{Quote, Sources, object, quotes_schema},
    sources_for,
    summarize::is_model_away,
};
use crate::{
    App, Caller,
    agent::{self, Extraction},
    command::{CommandCall, CommandHandler},
    tool::{Effect, ReadTool, ToolCall, ToolOutput, ToolSpec},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    ids::{ChannelId, DecisionId, MessageId, TopicId},
    output::{Message, Visibility},
    ports::model::ToolDefinition,
    redaction::Audience,
};
use dobby_store::{Fingerprint, SearchWords, StoredMessage};
use jiff::{Timestamp, tz::TimeZone};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use twilight_interactions::command::{CommandModel, CreateCommand};

/// The tool's name. Its one argument is `question`, in the asker's own words.
pub const TOOL: &str = "ask_server";

const MAX_QUESTION_CHARS: usize = 500;
const MESSAGES: u32 = 12;
const AROUND: u32 = 24;
const TOPICS: u32 = 5;
const DECISIONS: u32 = 6;
/// What the model reads at most, so that an answer does not take long.
const MAX_CHARS: usize = 16_000;
const MAX_STATEMENTS: usize = 5;
const CLOSEST: usize = 3;
const EXCERPT_CHARS: usize = 120;

const PROMPT: &str = "\
The text starts with a question that an officer of a student club asked. Answer it from the numbered \
sources after it: messages of their Discord server, summaries of them, and decisions.
Use only what the sources say. Answer in one to three short, plain sentences. Each names its sources \
by number, with an exact quote copied from each, long enough to prove it.
When sources disagree, the later one counts; if that is not clear, say both with their dates. A \
decision marked as replaced no longer holds.
If the sources do not answer the question, return no sentences. Never guess.";

const ANSWER: Extraction =
    Extraction { name: "answer", instructions: PROMPT, schema: answer_schema, max_tokens: 2000 };

fn answer_schema() -> Value {
    let sentence = object(&json!({"text": {"type": "string"}, "sources": quotes_schema()}));
    object(&json!({"sentences": {"type": "array", "items": sentence}}))
}

#[derive(Deserialize)]
struct Written {
    sentences: Vec<WrittenSentence>,
}

#[derive(Deserialize)]
struct WrittenSentence {
    text: String,
    sources: Vec<Quote>,
}

/// Ask about what was said in the server
#[derive(CommandModel, CreateCommand)]
#[command(name = "ask", desc = "Ask about what was said in the channels you can see")]
pub struct Ask {
    /// Your question
    #[command(max_length = 500)]
    question: String,
}

pub struct AskCommand;

#[async_trait]
impl CommandHandler for AskCommand {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        let Ask { question } = call.options()?;
        // The reply is private, so only the asker's own view counts.
        answer(app, &caller, Audience::Person(caller.user), &question, Limit::Count).await
    }
}

pub fn tool(access: AccessLevel) -> ToolSpec {
    ToolSpec {
        definition: ToolDefinition {
            name: TOOL,
            description: "Answers a question about what was said, planned or decided in the \
                Discord server, with links to the messages",
            parameters: object(&json!({
                "question": {"type": "string", "description": "The question, in the person's words"},
            })),
        },
        access,
        effect: Effect::Read(Box::new(AskTool)),
    }
}

struct AskTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    question: String,
}

#[async_trait]
impl ReadTool for AskTool {
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput> {
        let Arguments { question } = serde_json::from_value(call.arguments.0).map_err(|error| {
            Error::new(ErrorKind::InvalidInput, "reading a question").caused_by(error)
        })?;
        let (caller, readers) = (&call.caller, audience(&call.caller));
        Ok(answer(app, caller, readers, &question, Limit::AlreadyCounted).await?.into())
    }

    /// In a channel it uses only what everyone there can see.
    fn visibility(&self) -> Visibility {
        Visibility::Public
    }
}

/// One thing found, that the model may quote.
struct Found {
    key: Key,
    about: String,
    text: String,
    channel: ChannelId,
    messages: Vec<MessageId>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Message(MessageId, Fingerprint),
    Topic(TopicId),
    Decision(DecisionId),
}

/// Whether the question still has to be counted: in chat it was, before the model chose this tool.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Limit {
    Count,
    AlreadyCounted,
}

async fn answer(
    app: &App,
    caller: &Caller,
    audience: Audience,
    question: &str,
    limit: Limit,
) -> Result<Message> {
    if question.chars().count() > MAX_QUESTION_CHARS {
        return Err(Error::new(ErrorKind::InvalidInput, "answering a question")
            .told("That question is too long for me. Try it in one or two sentences."));
    }
    let nothing = || {
        let seen_by = match audience {
            Audience::Person(_) => "you",
            Audience::Channel(_) => "everyone here",
        };
        Message::new(format!(
            "I don't know. I found nothing about that in the channels I remember and {seen_by} can see."
        ))
    };
    let Some(words) = SearchWords::new(question) else { return Ok(nothing()) };
    let found = find(app, caller, audience, &words).await?;
    if found.is_empty() {
        return Ok(nothing());
    }

    let mut sources = Sources::new(&*app.services.redactor, audience)?;
    for source in &found {
        sources.add(&source.about, &source.text)?;
    }
    let ready = app.services.model.ready();
    // Nobody pays for a question that is not sent.
    if limit == Limit::Count
        && ready.is_ok()
        && let Some(refusal) = app.questions.count(caller.user, app.now())
    {
        return Ok(Message::new(refusal));
    }
    let asked = match ready {
        Ok(()) => sources.ask::<Written>(app, &ANSWER, Some(question)).await,
        Err(error) => Err(error),
    };
    let written = match asked {
        Ok(written) => written,
        Err(error) if agent::is_unusable(&error) => {
            tracing::warn!(%error, "an answer could not be read");
            Written { sentences: vec![] }
        }
        Err(error) if is_model_away(error.kind()) => {
            tracing::warn!(%error, "no answer: the model can't be used");
            let intro = "I can't put an answer together right now.";
            return closest(app, caller, audience, &found, intro, nothing()).await;
        }
        Err(error) => return Err(error),
    };
    let proven: Vec<(String, Vec<usize>)> = written
        .sentences
        .iter()
        .take(MAX_STATEMENTS)
        .filter_map(|sentence| sources.check(&sentence.text, &sentence.sources))
        .collect();
    if proven.is_empty() || proven.len() < written.sentences.len().min(MAX_STATEMENTS) {
        // What is left of an answer can say the opposite of the whole.
        let intro = "I don't know: I found no clear answer.";
        return closest(app, caller, audience, &found, intro, nothing()).await;
    }

    // The model can take minutes. What was deleted or hidden from someone meanwhile must not show.
    // That counts for all that it read: a sentence can hold more than what it cites.
    let still = still_usable(app, caller, audience, &found).await?;
    if !found.iter().all(|source| still.contains(&source.key)) {
        return Err(Error::new(ErrorKind::Conflict, "answering a question")
            .told("The messages changed while I was reading. Please ask again."));
    }
    let links = Links::new(app, caller.guild).await?;
    let mut message = Message::default();
    for (index, (text, used)) in proven.iter().enumerate() {
        message = message.then(if index == 0 { "" } else { " " }).then(text);
        for source in used {
            let source = &found[*source];
            message = links.cite(message, source.channel, &source.messages);
        }
    }
    Ok(message)
}

/// The best matches among what every reader of the answer can see.
async fn find(
    app: &App,
    caller: &Caller,
    audience: Audience,
    words: &SearchWords,
) -> Result<Vec<Found>> {
    let visible = sources_for(app, audience, caller.user).await?;
    if visible.is_empty() {
        return Ok(vec![]);
    }
    let (store, now, zone) = (&app.services.store, app.now(), app.time_zone().await?);
    let mut found = Vec::new();
    for decision in store.decisions().search(&visible, words, DECISIONS).await? {
        let replaced = if decision.is_replaced { ", replaced by a later one" } else { "" };
        let when = day(decision.decided_at, &zone);
        found.push(Found {
            key: Key::Decision(decision.id),
            about: format!("Decision ({}{replaced}), {when}", decision.status.as_str()),
            text: format!("{}: {}", decision.subject.expose(), decision.value.expose()),
            channel: decision.place.id,
            messages: decision.sources,
        });
    }
    let hits = store.messages().search(&visible, words, now, MESSAGES).await?;
    let ids = hits.iter().map(|message| message.at.message).collect();
    let around = store.messages().around(&visible, ids, now, AROUND).await?;
    let hits = hits.into_iter().map(|message| from_message(message, &zone));
    found.extend(hits);
    for topic in store.topics().search(&visible, words, TOPICS).await? {
        let about = format!("Summary, {}", day(topic.last_message_at, &zone));
        found.extend(topic.claims.into_iter().map(|claim| Found {
            key: Key::Topic(topic.id),
            about: about.clone(),
            text: claim.text.into_exposed(),
            channel: topic.place.id,
            messages: claim.sources,
        }));
    }
    found.extend(around.into_iter().map(|message| from_message(message, &zone)));
    let mut size = 0;
    found.retain(|source| !source.text.trim().is_empty());
    Ok(found
        .into_iter()
        .take_while(|source| {
            size += source.text.len();
            size <= MAX_CHARS
        })
        .collect())
}

fn from_message(message: StoredMessage, zone: &TimeZone) -> Found {
    Found {
        key: Key::Message(message.at.message, message.fingerprint),
        about: format!("{}, {}", message.author_name.expose(), day(message.sent_at, zone)),
        text: message.content.into_exposed(),
        channel: message.at.channel,
        messages: vec![message.at.message],
    }
}

fn day(time: Timestamp, zone: &TimeZone) -> String {
    time.to_zoned_datetime(zone.clone()).strftime("%b %-d, %Y").to_string()
}

/// What of it can still be read, and by everyone who will read the answer. Asks Discord again.
async fn still_usable(
    app: &App,
    caller: &Caller,
    audience: Audience,
    found: &[Found],
) -> Result<HashSet<Key>> {
    let visible = sources_for(app, audience, caller.user).await?;
    let (mut messages, mut topics, mut decisions) = (vec![], vec![], vec![]);
    for source in found {
        match &source.key {
            Key::Message(id, _) => messages.push(*id),
            Key::Topic(id) => topics.push(*id),
            Key::Decision(id) => decisions.push(*id),
        }
    }
    let store = &app.services.store;
    let messages = store.messages().still_readable(&visible, messages, app.now()).await?;
    let topics = store.topics().still_readable(&visible, topics).await?;
    let decisions = store.decisions().still_readable(&visible, decisions).await?;
    Ok(messages
        .into_iter()
        .map(|(id, fingerprint)| Key::Message(id, fingerprint))
        .chain(topics.into_iter().map(Key::Topic))
        .chain(decisions.into_iter().map(Key::Decision))
        .collect())
}

/// Instead of an answer: where to look.
async fn closest(
    app: &App,
    caller: &Caller,
    audience: Audience,
    found: &[Found],
    intro: &str,
    nothing: Message,
) -> Result<Message> {
    let still = still_usable(app, caller, audience, found).await?;
    let near: Vec<&Found> =
        found.iter().filter(|source| still.contains(&source.key)).take(CLOSEST).collect();
    if near.is_empty() {
        return Ok(nothing);
    }
    let links = Links::new(app, caller.guild).await?;
    let mut message = Message::new(format!("{intro} This looks closest:"));
    for source in near {
        let words = source.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut excerpt: String = words.chars().take(EXCERPT_CHARS).collect();
        if excerpt.len() < words.len() {
            excerpt.push('…');
        }
        message = message.then(format!("\n- {}: {excerpt}", source.about));
        message = links.cite(message, source.channel, &source.messages);
    }
    Ok(message)
}
