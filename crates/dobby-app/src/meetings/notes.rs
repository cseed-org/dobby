//! From what was said to short notes: first the statements, each with quotes that code checks, then the text
//! for each event. The model decides neither what is proven nor how long the notes are.

use super::{
    about::{Topic, choose, normal},
    budget,
    transcript::{Piece, Transcript},
};
use crate::{
    App,
    agent::{self, Extraction},
    features::tasks::plain,
    memory::{
        links::Links,
        sources::{Quote, Sources, object, one_line, quotes_schema},
    },
};
use dobby_core::{
    Result, ids::MessageId, output::Message, ports::discord::ChannelPlace, redaction::Audience,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::ops::Range;

/// For one event or project, with its headings.
pub const MAX_WORDS: usize = 120;
/// Of the first line. A longer one is left out.
const MAX_SUMMARY_WORDS: usize = 40;
/// Notes for more than this many events are no notes. The least certain are put together.
const MAX_GROUPS: usize = 8;
const MAX_NAME_CHARS: usize = 60;

const FIND: &str = "\
You read what was said in a meeting of a student club, oldest first, and list what matters.
kind is decision for something the group settled, proposed or left open; change for a fact that is now \
different, such as a date, place, owner or amount; task for something that someone has to do; point for \
anything else that one sentence of notes needs. Leave out greetings, jokes and small talk.
status is decided only if people agreed on it or someone who is responsible said so. It is proposed if \
someone suggested it and nobody settled it, and unclear if you can't tell.
text is one short plain sentence. Copy names, dates and numbers as they were written.
about is the event or project it belongs to, in the words used in the meeting, or null if that isn't clear.
owner is who has to do a task: the name as written, or the speaker's name if they said that they do it \
themselves. due is its date in the words used. Both are null unless someone said it.
Every item names its sources by number, each with an exact quote copied from it, long enough to prove it. \
If nothing matters, return no items.";

const FOUND: Extraction = Extraction {
    name: "meeting_items",
    instructions: FIND,
    schema: found_schema,
    max_tokens: 3000,
};

const WRITE: &str = "\
The sources are what was found in a meeting of a student club, all about the same matter.
Write notes in as few words as possible, at most 100 in all. No filler, no story of who said what.
summary is one sentence of at most 20 words that says what matters most, with the numbers of its sources.
lines has the sources worth keeping, except points: each with its number and a shorter plain sentence. Put \
together what says the same by keeping only one of them. Add nothing, and copy names, dates and numbers as \
they are. Don't say whether something was decided, who does it or by when: that is added.";

const NOTES: Extraction = Extraction {
    name: "meeting_notes",
    instructions: WRITE,
    schema: written_schema,
    max_tokens: 1000,
};

const SHORTER: &str = "\
The sources are what was found in a meeting of a student club, all about the same matter.
Notes on it became too long. Write them again in at most 60 words in all.
summary is one sentence of at most 12 words, with the numbers of its sources.
lines has only the most important sources, except points: each with its number and a sentence of at most 8 \
words. Add nothing, and copy names, dates and numbers as they are. Don't say whether something was \
decided, who does it or by when: that is added.";

const SHORT_NOTES: Extraction = Extraction {
    name: "meeting_notes",
    instructions: SHORTER,
    schema: written_schema,
    max_tokens: 1000,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Decision,
    Change,
    Task,
    Point,
}

/// How certain it is. The order is that of the notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Decided,
    Proposed,
    Unclear,
}

#[derive(Deserialize)]
struct Found {
    items: Vec<FoundItem>,
}

#[derive(Deserialize)]
struct FoundItem {
    kind: Kind,
    status: Status,
    text: String,
    about: Option<String>,
    owner: Option<String>,
    due: Option<String>,
    sources: Vec<Quote>,
}

/// A statement that is proven by what was said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub status: Status,
    pub text: String,
    /// The words used for the event or project.
    pub about: Option<String>,
    /// As said, for a task.
    pub owner: Option<String>,
    pub due: Option<String>,
    /// Which pieces of the transcript prove it.
    pub pieces: Vec<usize>,
}

#[derive(Deserialize)]
struct Written {
    summary: Summary,
    lines: Vec<WrittenLine>,
}

#[derive(Deserialize)]
struct Summary {
    text: String,
    sources: Vec<usize>,
}

#[derive(Deserialize)]
struct WrittenLine {
    source: usize,
    text: String,
}

/// Notes on one event or project, or on what belongs to none that is certain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notes {
    pub topic: Option<Topic>,
    /// What people called it, if they did.
    pub called: Option<String>,
    pub summary: Option<String>,
    /// Never a point. Their text is short.
    pub items: Vec<Item>,
    /// How many found no place.
    pub left_out: usize,
}

fn found_schema() -> Value {
    let text_or_null = json!({"type": ["string", "null"]});
    let item = object(&json!({
        "kind": {"enum": ["decision", "change", "task", "point"]},
        "status": {"enum": ["decided", "proposed", "unclear"]},
        "text": {"type": "string"},
        "about": text_or_null,
        "owner": text_or_null,
        "due": text_or_null,
        "sources": quotes_schema(),
    }));
    object(&json!({"items": {"type": "array", "items": item}}))
}

fn written_schema() -> Value {
    let numbers = json!({"type": "array", "items": {"type": "integer"}});
    let summary = object(&json!({"text": {"type": "string"}, "sources": numbers}));
    let line = object(&json!({"source": {"type": "integer"}, "text": {"type": "string"}}));
    object(&json!({"summary": summary, "lines": {"type": "array", "items": line}}))
}

/// Asks, and once more if the answer can't be used. Each request counts.
async fn ask<T: DeserializeOwned>(
    app: &App,
    sources: &mut Sources<'_>,
    task: &Extraction,
) -> Result<T> {
    budget::count(app).await?;
    match sources.ask_once(app, task).await {
        Err(error) if agent::is_unusable(&error) => {
            budget::count(app).await?;
            sources.ask_once(app, task).await
        }
        answered => answered,
    }
}

/// What matters in one part of the meeting, and nothing that isn't proven there.
pub async fn find(
    app: &App,
    place: ChannelPlace,
    transcript: &Transcript,
    chunk: Range<usize>,
) -> Result<Vec<Item>> {
    let pieces = &transcript.pieces[chunk.clone()];
    // Whoever can see the notes can see the channel.
    let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(place.id))?;
    let zone = app.time_zone().await?;
    for piece in pieces {
        let at = piece.at.to_zoned_datetime(zone.clone()).strftime("%a %Y-%m-%d %H:%M");
        let speaker = piece.speaker.as_ref().map_or("unknown speaker", |name| name.expose());
        sources.add(&format!("{speaker}, {at}"), piece.text.expose())?;
    }
    let Found { items } = ask(app, &mut sources, &FOUND).await?;
    let count = items.len();
    let items = items.into_iter().filter_map(|item| check(&sources, pieces, chunk.start, item));
    let items: Vec<Item> = items.collect();
    if items.len() < count {
        tracing::info!(dropped = count - items.len(), "left out parts of a meeting without proof");
    }
    Ok(items)
}

fn check(sources: &Sources<'_>, pieces: &[Piece], start: usize, item: FoundItem) -> Option<Item> {
    let (text, cited) = sources.check(&item.text, &item.sources)?;
    let said = |index: &usize| normal(pieces[*index].text.expose());
    let proof = cited.iter().map(said).collect::<Vec<_>>().join("\n");
    if !has_numbers_of(&text, &proof) {
        return None;
    }
    let is_task = item.kind == Kind::Task;
    let short = |text: Option<String>| {
        let text = one_line(&text?);
        (!text.is_empty() && text.chars().count() <= MAX_NAME_CHARS).then_some(text)
    };
    let speakers = || cited.iter().filter_map(|index| pieces[*index].speaker.as_ref());
    let owner = short(item.owner).filter(|owner| {
        let owner = normal(owner);
        let is_speaker = |name: &dobby_core::Sensitive| {
            let name = normal(name.expose());
            name == owner || name.split(' ').next() == Some(&owner)
        };
        is_task && (has_words(&proof, &owner) || speakers().any(is_speaker))
    });
    let due = short(item.due).filter(|due| is_task && has_words(&proof, &normal(due)));
    // It can have been named much earlier than what is said about it.
    let named = |about: &String| {
        pieces.iter().any(|piece| has_words(&normal(piece.text.expose()), &normal(about)))
    };
    let about = short(item.about).filter(named);
    let pieces = cited.into_iter().map(|index| start + index).collect();
    Some(Item { kind: item.kind, status: item.status, text, about, owner, due, pieces })
}

/// Whether the words stand there in this order, as whole words.
pub fn has_words(text: &str, words: &str) -> bool {
    let is_part = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    !words.is_empty()
        && text.match_indices(words).any(|(at, _)| {
            !is_part(text[..at].chars().next_back())
                && !is_part(text[at + words.len()..].chars().next())
        })
}

/// Whether each number in the text also stands in its proof: a wrong amount or date does the most harm.
fn has_numbers_of(text: &str, proof: &str) -> bool {
    let numbers = |text: &str| -> Vec<String> {
        let parts = text.split(|c: char| !c.is_ascii_digit());
        parts.filter(|part| !part.is_empty()).map(str::to_owned).collect()
    };
    let known = numbers(proof);
    numbers(text).iter().all(|number| known.contains(number))
}

/// Puts together what belongs to the same event or project, in the order in which they came up. `about` is
/// what the meeting was started for: it gets what nobody named.
pub fn group(items: Vec<Item>, about: Option<&Topic>, topics: &[Topic]) -> Vec<Notes> {
    let mut groups: Vec<Notes> = Vec::new();
    for item in items {
        let topic = match &item.about {
            None => about.cloned(),
            Some(name) => choose(name, about, topics),
        };
        let called = item.about.as_deref().map(normal);
        let is_same = |group: &&mut Notes| match (&topic, &group.topic) {
            (Some(topic), Some(other)) => topic.target == other.target,
            (None, None) => called == group.called.as_deref().map(normal),
            _ => false,
        };
        if let Some(group) = groups.iter_mut().find(is_same) {
            group.called = group.called.take().or(item.about.clone());
            group.items.push(item);
        } else if groups.len() < MAX_GROUPS {
            let called = item.about.clone();
            groups.push(Notes { topic, called, summary: None, items: vec![item], left_out: 0 });
        } else if let Some(last) = groups.last_mut() {
            (last.topic, last.called) = (None, None);
            last.items.push(item);
        }
    }
    groups
}

/// Writes the notes of one group, always within [`MAX_WORDS`].
pub async fn write(app: &App, place: ChannelPlace, group: Notes) -> Result<Notes> {
    let mut last = None;
    for task in [&NOTES, &SHORT_NOTES] {
        let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(place.id))?;
        for item in &group.items {
            let kind = match item.kind {
                Kind::Decision => "decision",
                Kind::Change => "change",
                Kind::Task => "task",
                Kind::Point => "point",
            };
            sources.add(kind, &item.text)?;
        }
        let written = match ask::<Written>(app, &mut sources, task).await {
            Ok(written) => written,
            // What was found is proven, so it can stand for itself.
            Err(error) if agent::is_unusable(&error) => break,
            Err(error) => return Err(error),
        };
        let notes = apply(&group, written);
        if notes.words() <= MAX_WORDS {
            return Ok(notes);
        }
        last = Some(notes);
    }
    let notes = last.unwrap_or_else(|| {
        let items = group.items.iter().filter(|item| item.kind != Kind::Point).cloned().collect();
        sorted(Notes { items, ..group })
    });
    Ok(notes.shorten())
}

/// Takes only the wording from the model. Whose, when and how certain it is stays as it was found.
fn apply(group: &Notes, written: Written) -> Notes {
    let find = |number: usize| number.checked_sub(1).and_then(|index| group.items.get(index));
    let mut items: Vec<Item> = Vec::new();
    for WrittenLine { source, text } in written.lines {
        let Some(item) = find(source).filter(|item| item.kind != Kind::Point) else { continue };
        if items.iter().any(|known| known.pieces == item.pieces && known.text == item.text) {
            continue;
        }
        let text = one_line(&text);
        let is_good = !text.is_empty()
            && text.chars().count() <= item.text.chars().count().max(MAX_NAME_CHARS)
            && has_numbers_of(&text, &item.text);
        let text = if is_good { text } else { item.text.clone() };
        items.push(Item { text, ..item.clone() });
    }
    let sources: Option<Vec<&Item>> = written.summary.sources.into_iter().map(find).collect();
    let sources = sources.unwrap_or_default();
    let proof = sources.iter().map(|item| &*item.text).collect::<Vec<_>>().join("\n");
    let summary = Some(one_line(&written.summary.text)).filter(|text| {
        !text.is_empty()
            && !sources.is_empty()
            && count(text) <= MAX_SUMMARY_WORDS
            && has_numbers_of(text, &proof)
    });
    sorted(Notes { items, summary, ..group.clone() })
}

fn sorted(mut notes: Notes) -> Notes {
    notes.items.sort_by_key(|item| (item.kind, item.status));
    notes
}

fn count(text: &str) -> usize {
    text.split_whitespace().filter(|word| word.contains(char::is_alphanumeric)).count()
}

impl Notes {
    pub fn is_empty(&self) -> bool {
        self.summary.is_none() && self.items.is_empty()
    }

    /// Of all that is shown but the name of the event.
    pub fn words(&self) -> usize {
        count(&self.lines().into_iter().map(|(line, _)| line).collect::<Vec<_>>().join("\n"))
    }

    /// Drops the least certain until it fits, and says how many.
    fn shorten(mut self) -> Self {
        while self.words() > MAX_WORDS {
            let least =
                (0..self.items.len()).max_by_key(|index| (self.items[*index].status, *index));
            let Some(least) = least else { break };
            self.items.remove(least);
            self.left_out += 1;
        }
        self
    }

    /// The text, line by line, each with the pieces that prove it.
    pub fn lines(&self) -> Vec<(String, &[usize])> {
        let mut lines: Vec<(String, &[usize])> = Vec::new();
        lines.extend(self.summary.iter().map(|text| (plain(text), &[][..])));
        for (kind, title) in
            [(Kind::Decision, "Decisions"), (Kind::Change, "What changed"), (Kind::Task, "Tasks")]
        {
            let mut items = self.items.iter().filter(|item| item.kind == kind).peekable();
            if items.peek().is_some() {
                lines.push((format!("**{title}**"), &[]));
            }
            lines.extend(items.map(|item| (line(item), &*item.pieces)));
        }
        if self.left_out > 0 {
            lines.push((format!("And {} more, left out to stay short.", self.left_out), &[]));
        }
        lines
    }
}

/// Which status goes without saying depends on the kind, but a doubt is always said.
fn line(item: &Item) -> String {
    let status = match item.status {
        Status::Decided => "",
        Status::Proposed => "Proposed: ",
        Status::Unclear => "Unclear: ",
    };
    let more: Vec<String> =
        [&item.owner, &item.due].into_iter().flatten().map(|it| plain(it)).collect();
    let more = if more.is_empty() { String::new() } else { format!(" ({})", more.join(", ")) };
    format!("- {status}{}{more}", plain(&item.text))
}

/// The notes as a message for the place where the meeting was. An event's full name is said only if
/// `may_name`, or if people said it there.
pub fn message(
    notes: &[Notes],
    about: Option<&Topic>,
    transcript: &Transcript,
    place: ChannelPlace,
    links: &Links,
    may_name: bool,
) -> Message {
    let was_said = |name: &str| {
        transcript.pieces.iter().any(|piece| has_words(&normal(piece.text.expose()), &normal(name)))
    };
    let mut message = Message::new("**Notes of this meeting**");
    for group in notes {
        let full = group
            .topic
            .as_ref()
            .filter(|topic| may_name || about == Some(topic) || was_said(topic.name.expose()));
        let name = full.map(|topic| topic.name.expose()).or(group.called.as_deref());
        let name = name.map_or_else(|| "Other".into(), plain);
        message = message.then(format!("\n\n__{name}__"));
        for (line, pieces) in group.lines() {
            message = message.then(format!("\n{line}"));
            let sources: Vec<MessageId> = pieces
                .iter()
                .filter_map(|index| Some(transcript.pieces.get(*index)?.source.as_ref()?.0))
                .collect();
            message = links.cite(message, place.id, &sources);
        }
    }
    for gap in &transcript.gaps {
        let from = gap.from.as_second();
        message = message.then(format!(
            "\n\nThis was too long for Dobby: what came after <t:{from}:t> is not in the notes."
        ));
    }
    message
}

#[cfg(test)]
mod tests;
