//! From what was said to short notes: first the statements, each with quotes that code checks, then the text
//! of the whole meeting. The model decides neither what is proven nor how long the notes are.

use super::{
    about::{Topic, choose, normal, says_nothing},
    budget,
    transcript::{CHUNK_CHARS, Gap, Piece, Transcript},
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
    Result, Sensitive, ids::MessageId, output::Message, ports::discord::ChannelPlace,
    redaction::Audience,
};
use dobby_store::meetings::Meeting;
use jiff::Timestamp;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::ops::Range;

/// For what is said on one event or project, with its headings and the summary of the meeting.
pub const MAX_WORDS: usize = 120;
/// Of the first line. A longer one is left out.
const MAX_SUMMARY_WORDS: usize = 40;
/// Notes on more events than this are no notes. What comes up last is put together.
const MAX_SECTIONS: usize = 8;
const MAX_NAME_CHARS: usize = 60;
/// Of a statement with the names in front. The dashboard takes no longer one.
const MAX_TEXT_CHARS: usize = 500;

/// Not a name when it stands alone at the start of one.
const NO_NAMES: [&str; 8] = ["the", "a", "an", "our", "my", "dr", "mr", "ms"];
/// First names that are words too: they count only with a capital letter.
const WORDS_TOO: [&str; 10] =
    ["will", "may", "can", "mark", "art", "hope", "bill", "grant", "chase", "drew"];
/// Beside all words that end in "n't".
const NEGATIONS: [&str; 15] = [
    "no", "not", "never", "none", "nobody", "nothing", "without", "cannot", "dont", "cant", "wont",
    "isnt", "arent", "doesnt", "didnt",
];

const FIND: &str = "\
You read what was said in a meeting of a student club, oldest first, and list what matters.
kind is decision for something the group settled, proposed or left open; change for a fact that is now \
different, such as a date, place, owner or amount; task for something that someone has to do; point for \
anything else that one sentence of notes needs. Leave out greetings, jokes and small talk.
status is decided only if people agreed on it or someone who is responsible said so. It is proposed if \
someone suggested it and nobody settled it, and unclear if you can't tell.
text is one short plain sentence that people understand without the rest: it names what it is about. Copy \
names, dates and numbers as they were written.
about has the events and projects it belongs to, in the words used in the meeting: usually one, several only \
if it holds for each of them, and none if that isn't clear.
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
The sources are what was found in one meeting of a student club, each with how certain it is and the event or \
project it is about.
Write notes in as few words as possible, at most 80 for each event or project. No filler, no story of who \
said what.
summary is one sentence of at most 20 words that says what matters most of what is decided, with the numbers \
of its sources. Leave it empty if nothing is decided.
lines has the sources worth keeping, except points: each with its number and a shorter plain sentence. Each \
is read without the others, so keep the name of what it is about. Put together what says the same by keeping \
only one of them. Add nothing, and copy names, dates, numbers and \
every \"not\" as they are. Don't say whether something was decided, who does it or by when: that is added.";

const NOTES: Extraction = Extraction {
    name: "meeting_notes",
    instructions: WRITE,
    schema: written_schema,
    max_tokens: 2000,
};

const SHORTER: &str = "\
The sources are what was found in one meeting of a student club, each with how certain it is and the event or \
project it is about.
Notes on it became too long. Write them again in at most 50 words for each event or project.
summary is one sentence of at most 12 words on what is decided, with the numbers of its sources, or empty.
lines has only the most important sources, except points: each with its number and a sentence of at most 8 \
words that keeps the name of what it is about. Add nothing, and copy names, dates, numbers and every \"not\" as \
they are. Don't say whether something was decided, who does it or by when: that is added.";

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
    about: Vec<String>,
    owner: Option<String>,
    due: Option<String>,
    sources: Vec<Quote>,
}

/// An event or project that something belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    /// What people called it, if they did.
    pub called: Option<String>,
    /// The one on the dashboard, if only one can be meant.
    pub topic: Option<Topic>,
}

impl About {
    /// As people called it if that says which one, or else its name on the dashboard: that of what the meeting was announced for.
    fn name(&self) -> Option<&str> {
        let called = self.called.as_deref().filter(|name| !says_nothing(name));
        called.or(self.topic.as_ref().map(|topic| topic.name.expose()))
    }

    /// Whether both are the same one, as far as anyone can tell.
    fn is(&self, other: &Self) -> bool {
        let name = |it: &Self| it.called.as_deref().map(normal);
        match (&self.topic, &other.topic) {
            (Some(one), Some(other)) => one.target == other.target,
            (None, None) => name(self) == name(other),
            _ => false,
        }
    }
}

/// A statement that is proven by what was said, and is understood without the others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub status: Status,
    pub text: String,
    /// Any number of them, each once.
    pub about: Vec<About>,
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

/// All that is noted of one meeting. Nothing here depends on where it is shown or kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notes {
    /// The event or project that it was started for.
    pub title: Option<Sensitive>,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    /// Who said something, in the order in which they first did.
    pub people: Vec<Sensitive>,
    pub summary: Option<String>,
    pub sections: Vec<Section>,
    /// What is missing, in order.
    pub gaps: Vec<Gap>,
}

/// The decisions, changes and tasks that belong to the same events or projects, or to none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub about: Vec<About>,
    /// Never a point. Their text is short.
    pub items: Vec<Item>,
    /// How many are not among them.
    pub left_out: usize,
}

fn found_schema() -> Value {
    let text_or_null = json!({"type": ["string", "null"]});
    let item = object(&json!({
        "kind": {"type": "string", "enum": ["decision", "change", "task", "point"]},
        "status": {"type": "string", "enum": ["decided", "proposed", "unclear"]},
        "text": {"type": "string"},
        "about": {"type": "array", "items": {"type": "string"}},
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

/// Asks, and once more if the answer can't be used. Each request counts. The same text would only be cut off
/// again.
async fn ask<T: DeserializeOwned>(
    app: &App,
    sources: &mut Sources<'_>,
    task: &Extraction,
) -> Result<T> {
    budget::count(app).await?;
    match sources.ask_once(app, task).await {
        Err(error) if agent::is_unusable(&error) && !agent::is_cut_off(&error) => {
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
    let speakers = transcript.speakers();
    let items =
        items.into_iter().filter_map(|item| check(&sources, pieces, &speakers, chunk.start, item));
    let items: Vec<Item> = items.collect();
    if items.len() < count {
        tracing::info!(dropped = count - items.len(), "left out parts of a meeting without proof");
    }
    Ok(items)
}

fn check(
    sources: &Sources<'_>,
    pieces: &[Piece],
    everyone: &[&Sensitive],
    start: usize,
    item: FoundItem,
) -> Option<Item> {
    let (text, cited) = sources.check(&item.text, &item.sources)?;
    let said = |index: &usize| normal(pieces[*index].text.expose());
    let proof = cited.iter().map(said).collect::<Vec<_>>().join("\n");
    let speakers = || cited.iter().filter_map(|index| pieces[*index].speaker.as_ref());
    let writers: Vec<_> = speakers().collect();
    if !has_numbers_of(&text, &proof) || names_another(&text, &proof, &writers, everyone) {
        return None;
    }
    let is_task = item.kind == Kind::Task;
    let short = |text: Option<String>| {
        let text = one_line(&text?);
        (!text.is_empty() && text.chars().count() <= MAX_NAME_CHARS).then_some(text)
    };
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
    let about = item.about.into_iter().filter_map(|name| short(Some(name)).filter(named));
    let about = about.map(|name| About { called: Some(name), topic: None }).collect();
    let pieces = cited.into_iter().map(|index| start + index).collect();
    Some(Item { kind: item.kind, status: item.status, text, about, owner, due, pieces })
}

/// How a text begins that says nothing of its subject.
const VAGUE_STARTS: [&str; 24] = [
    "this", "that", "these", "those", "he", "she", "his", "her", "their", "yes", "no", "on", "at",
    "in", "to", "from", "for", "by", "with", "until", "before", "after", "same", "also",
];
/// Words that stand for something said elsewhere.
const VAGUE_WORDS: [&str; 7] = ["it", "its", "they", "them", "both", "there", "one"];

/// Whether a text may need another one to be understood. Rather too often: then it only gets a name.
fn is_vague(text: &str) -> bool {
    let text = normal(text);
    let mut words = text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
    let Some(first) = words.next() else { return true };
    VAGUE_STARTS.contains(&first)
        || first.starts_with(|c: char| c.is_ascii_digit())
        || std::iter::once(first).chain(words).any(|word| VAGUE_WORDS.contains(&word))
}

fn names_one_of(text: &str, about: &[About]) -> bool {
    let text = normal(text);
    about.iter().filter_map(About::name).any(|name| has_words(&text, &normal(name)))
}

/// The text with what it is about in front, if it doesn't say so and may not be understood alone.
fn standing_alone(text: String, about: &[About]) -> String {
    let lower = normal(&text);
    // "The event is on the lawn" is as little as "it".
    let says_which = |one: &About| {
        let called = one.called.as_deref().filter(|name| says_nothing(name));
        !called.is_some_and(|name| has_words(&lower, &normal(name)))
    };
    let is_clear = !is_vague(&text) && about.iter().all(says_which);
    if names_one_of(&text, about) || is_clear {
        return text;
    }
    // What doesn't fit is a name, never a part of the statement.
    let mut room = MAX_TEXT_CHARS.saturating_sub(text.chars().count() + 2);
    let mut names: Vec<&str> = Vec::new();
    for name in about.iter().filter_map(About::name) {
        let size = name.chars().count() + " and ".len();
        if size > room {
            break;
        }
        room -= size;
        names.push(name);
    }
    if names.is_empty() { text } else { format!("{}: {text}", names.join(" and ")) }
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

/// Whether the text names somebody from the meeting whom its proof doesn't name, and who didn't write it. "I"
/// stands for the writer.
fn names_another(text: &str, proof: &str, writers: &[&Sensitive], everyone: &[&Sensitive]) -> bool {
    let first = |name: &str| name.split(' ').next().unwrap_or_default().to_owned();
    let writers: Vec<String> = writers.iter().map(|name| normal(name.expose())).collect();
    let lower = normal(text);
    let says = |name: &str| {
        if NO_NAMES.contains(&name) {
            false
        } else if WORDS_TOO.contains(&name) {
            let capital: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
            has_words(text, &(capital + name.get(1..).unwrap_or_default()))
        } else {
            has_words(&lower, name)
        }
    };
    everyone.iter().any(|name| {
        let full = normal(name.expose());
        let short = first(&full);
        let is_full = full != short && has_words(&lower, &full);
        let is_known = has_words(proof, &full)
            || has_words(proof, &short)
            || writers.contains(&full)
            // Two people can share a first name.
            || !is_full && writers.iter().any(|writer| first(writer) == short);
        (is_full || says(&short)) && !is_known
    })
}

/// Whether each number in the text also stands in its proof: a wrong amount or date does the most harm.
fn has_numbers_of(text: &str, proof: &str) -> bool {
    let known = numbers(proof);
    numbers(text).iter().all(|number| known.contains(number))
}

/// Each number whole, in one spelling: 1,200 is 1200, 6.30 is 6:30, and 6:00 is 6.
fn numbers(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let is_digit = |index: usize| chars.get(index).is_some_and(char::is_ascii_digit);
    let (mut found, mut number) = (Vec::new(), String::new());
    for (index, c) in chars.iter().enumerate() {
        let is_inside = !number.is_empty() && is_digit(index + 1);
        let is_thousand = (index + 1..index + 4).all(is_digit) && !is_digit(index + 4);
        match c {
            '0'..='9' => number.push(*c),
            ',' if is_inside && is_thousand => {}
            ',' | '.' | ':' if is_inside => number.push(':'),
            '/' if is_inside => number.push('/'),
            _ => found.extend((!number.is_empty()).then(|| std::mem::take(&mut number))),
        }
    }
    found.push(number);
    found.retain(|number| !number.is_empty());
    let short = |number: String| number.strip_suffix(":00").map(str::to_owned).unwrap_or(number);
    found.into_iter().map(short).collect()
}

/// Whether it says that something is not so.
fn is_negated(text: &str) -> bool {
    let text = normal(text).replace('\u{2019}', "'");
    let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '\'');
    words.any(|word| word.ends_with("n't") || NEGATIONS.contains(&word))
}

/// Finds the events and projects that are meant, and puts together what belongs to the same ones, in the
/// order in which they came up. `about` is what the meeting was started for: it gets what nobody named.
/// From then on each text stands alone, if it is known what it is about.
pub fn group(items: Vec<Item>, about: Option<&Topic>, topics: &[Topic]) -> Vec<Section> {
    let mut groups: Vec<Section> = Vec::new();
    for mut item in items {
        let mut known: Vec<About> = Vec::new();
        for mut one in std::mem::take(&mut item.about) {
            one.topic = one.called.as_deref().and_then(|name| choose(name, about, topics));
            if !known.iter().any(|other| other.is(&one)) {
                known.push(one);
            }
        }
        if known.is_empty() {
            known.extend(about.map(|topic| About { called: None, topic: Some(topic.clone()) }));
        }
        item.about = known;
        item.text = standing_alone(item.text, &item.about);
        let is_same = |group: &&mut Section| {
            let is_there = |one: &About| group.about.iter().any(|other| other.is(one));
            group.about.len() == item.about.len() && item.about.iter().all(is_there)
        };
        if let Some(group) = groups.iter_mut().find(is_same) {
            for one in &mut group.about {
                let same = item.about.iter().find(|other| other.is(one));
                one.called = one.called.take().or(same.and_then(|same| same.called.clone()));
            }
            group.items.push(item);
        } else if groups.len() < MAX_SECTIONS {
            groups.push(Section { about: item.about.clone(), items: vec![item], left_out: 0 });
        } else if let Some(last) = groups.last_mut() {
            last.about.clear();
            last.items.push(item);
        }
    }
    groups
}

/// Writes the notes on what was found, always within [`MAX_WORDS`].
pub async fn write(
    app: &App,
    place: ChannelPlace,
    meeting: &Meeting,
    transcript: &Transcript,
    sections: Vec<Section>,
    mut gaps: Vec<Gap>,
) -> Result<Notes> {
    gaps.extend(&transcript.gaps);
    gaps.sort_by_key(|gap| gap.from);
    let found = Notes {
        title: meeting.target.is_some().then(|| meeting.title.clone()),
        started_at: meeting.started_at,
        ended_at: meeting.ended_at.unwrap_or(meeting.ends_at),
        people: transcript.speakers().into_iter().cloned().collect(),
        summary: None,
        sections,
        gaps,
    };
    if found.sections.is_empty() {
        return Ok(found);
    }
    let found = found.within(CHUNK_CHARS);
    let mut last = None;
    for task in [&NOTES, &SHORT_NOTES] {
        let mut sources = Sources::new(&*app.services.redactor, Audience::Channel(place.id))?;
        for section in &found.sections {
            let names: Vec<_> =
                section.about.iter().filter_map(|it| it.called.as_deref()).collect();
            let about = if names.is_empty() {
                String::new()
            } else {
                format!(" on {}", names.join(" and "))
            };
            for item in &section.items {
                let kind = match item.kind {
                    Kind::Decision => "decision",
                    Kind::Change => "change",
                    Kind::Task => "task",
                    Kind::Point => "point",
                };
                let status = match item.status {
                    Status::Decided => "decided",
                    Status::Proposed => "only proposed",
                    Status::Unclear => "unclear",
                };
                sources.add(&format!("{status} {kind}{about}"), &item.text)?;
            }
        }
        let written = match ask::<Written>(app, &mut sources, task).await {
            Ok(written) => written,
            Err(error) if agent::is_cut_off(&error) => continue,
            // What was found is proven, so it can stand for itself.
            Err(error) if agent::is_unusable(&error) => break,
            Err(error) => return Err(error),
        };
        let notes = apply(&found, written);
        if notes.longest().is_none() {
            return Ok(notes);
        }
        last = Some(notes);
    }
    Ok(last.unwrap_or_else(|| found.without_points()).shorten())
}

/// Takes only the wording from the model. Whose, when, how certain and about what it is stays as it was
/// found, and what it has no line for is counted. Without any line, what was found stands for itself.
fn apply(found: &Notes, written: Written) -> Notes {
    let all = || found.sections.iter().flat_map(|section| &section.items);
    let find = |number: usize| number.checked_sub(1).and_then(|index| all().nth(index));
    let mut sections: Vec<Section> =
        found.sections.iter().map(|it| Section { items: vec![], ..it.clone() }).collect();
    let mut used: Vec<usize> = Vec::new();
    for WrittenLine { source, text } in written.lines {
        let Some(item) = find(source).filter(|item| item.kind != Kind::Point) else { continue };
        if used.contains(&source) {
            continue;
        }
        used.push(source);
        // Numbers go on from one section to the next.
        let mut before = 0;
        let section = found.sections.iter().position(|section| {
            before += section.items.len();
            source <= before
        });
        let Some(section) = section.and_then(|index| sections.get_mut(index)) else { continue };
        let text = one_line(&text);
        // Each is read without the others, so it keeps the names in it.
        let has = |text: &str, name: &str| has_words(&normal(text), &normal(name));
        let mut names = item.about.iter().filter_map(About::name);
        let is_good = !text.is_empty()
            && names.all(|name| has(&text, name) || !has(&item.text, name))
            && (names_one_of(&text, &item.about) || !is_vague(&text) || is_vague(&item.text))
            && text.chars().count() <= item.text.chars().count().max(MAX_NAME_CHARS)
            && has_numbers_of(&text, &item.text)
            && is_negated(&text) == is_negated(&item.text);
        let text = if is_good { text } else { item.text.clone() };
        section.items.push(Item { text, ..item.clone() });
    }
    if sections.iter().all(|section| section.items.is_empty()) {
        sections.clone_from(&found.sections);
    }
    for (section, found) in sections.iter_mut().zip(&found.sections) {
        let is_shown = |item: &&Item| item.kind != Kind::Point;
        let found = found.items.iter().filter(is_shown).count();
        section.left_out += found.saturating_sub(section.items.iter().filter(is_shown).count());
    }
    let sources: Option<Vec<&Item>> = written.summary.sources.into_iter().map(find).collect();
    let sources = sources.unwrap_or_default();
    let proof = sources.iter().map(|item| &*item.text).collect::<Vec<_>>().join("\n");
    let summary = Some(one_line(&written.summary.text)).filter(|text| {
        !text.is_empty()
            && !sources.is_empty()
            // It stands on top without a mark, so nothing in it may be open.
            && sources.iter().all(|item| item.status == Status::Decided)
            && count(text) <= MAX_SUMMARY_WORDS
            && has_numbers_of(text, &proof)
            && is_negated(text) == is_negated(&proof)
    });
    Notes { summary, sections, ..found.clone() }.without_points()
}

fn count(text: &str) -> usize {
    text.split_whitespace().filter(|word| word.contains(char::is_alphanumeric)).count()
}

impl Notes {
    pub fn is_empty(&self) -> bool {
        self.summary.is_none() && self.sections.is_empty() && self.gaps.is_empty()
    }

    /// In the order in which they are shown, and without what has nothing to show.
    fn without_points(mut self) -> Self {
        for section in &mut self.sections {
            section.items.retain(|item| item.kind != Kind::Point);
            section.items.sort_by_key(|item| (item.kind, item.status));
        }
        self.sections.retain(|section| !section.items.is_empty() || section.left_out > 0);
        self
    }

    /// What fits in one request: first without points, which nobody sees, then without the least certain, which
    /// are counted.
    fn within(mut self, most: usize) -> Self {
        // With its number, kind and status.
        let size = |section: &Section, item: &Item| {
            let names = section.about.iter().filter_map(|one| one.called.as_deref());
            let names: usize = names.map(|name| name.chars().count() + 5).sum();
            item.text.chars().count() + names + 40
        };
        let all = |notes: &Self| -> usize {
            let sections = notes.sections.iter();
            sections.flat_map(|it| it.items.iter().map(|item| size(it, item))).sum()
        };
        let mut used = all(&self);
        while used > most {
            let items = self.sections.iter().enumerate().flat_map(|(at, section)| {
                let items = section.items.iter().enumerate();
                items.map(move |(index, item)| (item.kind == Kind::Point, item.status, at, index))
            });
            let Some((is_point, _, at, index)) = items.max() else { break };
            let section = &mut self.sections[at];
            let item = section.items.remove(index);
            section.left_out += usize::from(!is_point);
            used -= size(section, &item);
        }
        self
    }

    /// The sections on an event or project that have too many words together, with the summary. What belongs
    /// to several counts for each.
    fn longest(&self) -> Option<Vec<usize>> {
        let summary = self.summary.as_deref().map_or(0, count);
        let with = |one: &About| -> Vec<usize> {
            let has = |section: &Section| section.about.iter().any(|other| other.is(one));
            (0..self.sections.len()).filter(|index| has(&self.sections[*index])).collect()
        };
        let named = self.sections.iter().flat_map(|section| &section.about).map(with);
        let unnamed = (0..self.sections.len())
            .filter(|index| self.sections[*index].about.is_empty())
            .map(|index| vec![index]);
        named.chain(unnamed).find(|indexes| {
            let words: usize = indexes.iter().map(|index| self.sections[*index].words()).sum();
            summary + words > MAX_WORDS
        })
    }

    /// Drops the least certain until it fits, and says how many.
    fn shorten(mut self) -> Self {
        while let Some(sections) = self.longest() {
            let items = sections.iter().flat_map(|section| {
                let items = self.sections[*section].items.iter().enumerate();
                items.map(|(index, item)| (item.status, *section, index))
            });
            let Some((_, section, index)) = items.max() else { break };
            self.sections[section].items.remove(index);
            self.sections[section].left_out += 1;
        }
        self
    }
}

impl Section {
    fn words(&self) -> usize {
        self.lines().iter().map(|(line, _)| count(line)).sum()
    }

    /// The text, line by line, each with the pieces that prove it.
    fn lines(&self) -> Vec<(String, &[usize])> {
        let mut lines: Vec<(String, &[usize])> = Vec::new();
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
/// `may_name`, if people said it there, or if it is what the meeting is `about`: leave that out if its name
/// may not be said.
pub fn message(
    notes: &Notes,
    about: Option<&Topic>,
    transcript: &Transcript,
    place: ChannelPlace,
    links: &Links,
    may_name: bool,
) -> Message {
    let was_said = |name: &str| {
        transcript.pieces.iter().any(|piece| has_words(&normal(piece.text.expose()), &normal(name)))
    };
    let title = notes.title.as_ref().map(|title| title.expose());
    let title = title.filter(|title| about.is_some() || was_said(title));
    let title = title.map(|title| format!(": {}", plain(title)));
    let people: Vec<String> = notes.people.iter().map(|name| plain(name.expose())).collect();
    let mut message = Message::new(format!(
        "**Notes of this meeting{}**\n-# <t:{}:f> to <t:{}:t>, with {}",
        title.unwrap_or_default(),
        notes.started_at.as_second(),
        notes.ended_at.as_second(),
        people.join(", ")
    ));
    if let Some(summary) = &notes.summary {
        message = message.then(format!("\n{}", plain(summary)));
    }
    for group in &notes.sections {
        let name = |one: &About| {
            let full = one.topic.as_ref();
            let full = full
                .filter(|topic| may_name || about == Some(*topic) || was_said(topic.name.expose()));
            let name = full.map(|topic| topic.name.expose()).or(one.called.as_deref());
            name.map(plain)
        };
        let names: Vec<String> = group.about.iter().filter_map(name).collect();
        let name = if names.is_empty() { "Other".into() } else { names.join(", ") };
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
    for gap in &notes.gaps {
        let from = gap.from.as_second();
        message = message.then(match gap.until.map(Timestamp::as_second) {
            Some(until) => format!(
                "\n\nThis was too much for Dobby: what was said from <t:{from}:t> to <t:{until}:t> is not in \
                 the notes."
            ),
            None => format!(
                "\n\nThis was too long for Dobby: what came after <t:{from}:t> is not in the notes."
            ),
        });
    }
    message
}

#[cfg(test)]
mod tests;
