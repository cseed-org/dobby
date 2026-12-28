//! From what was said to short notes: first the statements, each with quotes that code checks, then the text
//! of the whole meeting. The model decides neither what is proven nor how long the notes are.

use super::{
    about::{Topic, choose, normal, says_nothing},
    budget,
    proof::{
        cut_words, first_name, has_days_of, has_numbers_of, has_words, is_negated, mentioned,
        names_another, sentences, with_names,
    },
    transcript::{CHUNK_CHARS, Piece, Transcript},
};
use crate::{
    App,
    agent::{self, Extraction},
    memory::sources::{Quote, Sources, object, one_line, quotes_schema},
};
use dobby_core::{Result, Sensitive, ids::UserId, redaction::Audience};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::ops::Range;

/// For what is said on one event or project, with the summary of the meeting.
pub const MAX_WORDS: usize = 120;
/// Of the first line. A longer one is left out.
const MAX_SUMMARY_WORDS: usize = 40;
/// Notes on more events than this are no notes. What comes up last is put together.
const MAX_SECTIONS: usize = 8;
const MAX_NAME_CHARS: usize = 60;
/// Of a statement with the names in front. The dashboard takes no longer one.
const MAX_TEXT_CHARS: usize = 500;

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
themselves. If someone agreed to what they were asked, cite both messages. due is its date in the words used. Both are null unless someone said it.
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
    /// Whether that is what people said, word for word. Then it stays so.
    pub is_quoted: bool,
    /// Any number of them, each once.
    pub about: Vec<About>,
    /// As said, for a task.
    pub owner: Option<String>,
    pub due: Option<String>,
    /// Whether the owner or the date of a task was named without proof, and is left out.
    pub unsure: Vec<&'static str>,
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    pub summary: Option<String>,
    pub sections: Vec<Section>,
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

/// What matters in one part of the meeting, and nothing that isn't proven there. Also how many decisions,
/// changes and tasks were dropped for that.
pub async fn find(
    app: &App,
    officer: UserId,
    transcript: &Transcript,
    chunk: Range<usize>,
) -> Result<(Vec<Item>, usize)> {
    let pieces = &transcript.pieces[chunk.clone()];
    // The draft is theirs alone, and it was their meeting.
    let mut sources = Sources::new(&*app.services.redactor, Audience::Person(officer))?;
    let zone = app.time_zone().await?;
    for piece in pieces {
        let at = piece.at.to_zoned_datetime(zone.clone()).strftime("%a %Y-%m-%d %H:%M");
        let speaker = piece.speaker.as_ref().map_or("unknown speaker", |name| name.expose());
        sources.add(&format!("{speaker}, {at}"), piece.text.expose())?;
    }
    let Found { items } = ask(app, &mut sources, &FOUND).await?;
    let speakers = transcript.speakers();
    let (mut proven, mut dropped) = (Vec::new(), 0);
    for item in items {
        let kind = item.kind;
        match check(&sources, pieces, &speakers, chunk.start, item) {
            Some(item) => proven.push(item),
            // Nobody misses a point: it is never shown.
            None => dropped += usize::from(kind != Kind::Point),
        }
    }
    if dropped > 0 {
        tracing::info!(dropped, "left out parts of a meeting without proof");
    }
    Ok((proven, dropped))
}

fn check(
    sources: &Sources<'_>,
    pieces: &[Piece],
    speakers: &[(&Sensitive, Option<UserId>)],
    start: usize,
    item: FoundItem,
) -> Option<Item> {
    let (text, cited) = sources.check(&item.text, &item.sources)?;
    // People are often asked by a mention, which has no name in it.
    let said = |index: &usize| {
        let text = pieces[*index].text.expose();
        let names = mentioned(text, speakers).into_iter().map(|name| name.expose());
        normal(&std::iter::once(text).chain(names).collect::<Vec<_>>().join(" "))
    };
    let proof = cited.iter().map(said).collect::<Vec<_>>().join("\n");
    let writers: Vec<_> =
        cited.iter().filter_map(|index| pieces[*index].speaker.as_ref()).collect();
    let everyone: Vec<_> = speakers.iter().map(|(name, _)| *name).collect();
    let short = |text: Option<String>| {
        let text = one_line(&text?);
        (!text.is_empty() && text.chars().count() <= MAX_NAME_CHARS).then_some(text)
    };
    // It can have been named much earlier than what is said about it.
    let named = |about: &String| {
        pieces.iter().any(|piece| has_words(&normal(piece.text.expose()), &normal(about)))
    };
    let about = item.about.into_iter().filter_map(|name| short(Some(name)).filter(named));
    let about: Vec<String> = about.collect();
    // Somebody can be called April, and an event the March mixer.
    let names = writers.iter().map(|name| name.expose());
    let days = std::iter::once(&*proof).chain(names).collect::<Vec<_>>().join("\n");
    let events: Vec<_> = about.iter().map(String::as_str).collect();
    // The model may quote "book the gym" from "don't book the gym".
    let said: Vec<_> =
        item.sources.iter().filter_map(|quote| sentence(sources, pieces, quote)).collect();
    let is_quoted = said.iter().any(|(_, said)| is_negated(said)) != is_negated(&text);
    let (text, is_cut) = if is_quoted {
        // It may say the opposite. Their own words can't.
        in_their_words(&said, speakers)
    } else if has_numbers_of(&text, &proof)
        && has_days_of(&text, &days, &events)
        && !names_another(&text, &proof, &writers, &everyone)
    {
        (text, false)
    } else {
        return None;
    };
    // The "not" can be in what is missing.
    let status = if is_cut { Status::Unclear } else { item.status };
    let is_task = item.kind == Kind::Task;
    let is_named =
        |text: &Option<String>| text.as_deref().is_some_and(|it| !one_line(it).is_empty());
    let (has_owner, has_due) = (is_named(&item.owner), is_named(&item.due));
    let owner = short(item.owner).filter(|owner| {
        let owner = normal(owner);
        let is_writer = |name: &&Sensitive| {
            let name = normal(name.expose());
            name == owner || first_name(&name) == owner
        };
        is_task && (has_words(&proof, &owner) || writers.iter().any(is_writer))
    });
    let due = short(item.due).filter(|due| is_task && has_words(&proof, &normal(due)));
    let mut unsure = Vec::new();
    unsure.extend((is_task && has_owner && owner.is_none()).then_some("owner"));
    unsure.extend((is_task && has_due && due.is_none()).then_some("date"));
    let about = about.into_iter().map(|name| About { called: Some(name), topic: None }).collect();
    let pieces = cited.into_iter().map(|index| start + index).collect();
    Some(Item { kind: item.kind, status, text, is_quoted, about, owner, due, unsure, pieces })
}

/// The whole sentence that a quote stands in, and who said it.
fn sentence<'a>(
    sources: &Sources<'_>,
    pieces: &'a [Piece],
    quote: &Quote,
) -> Option<(Option<&'a Sensitive>, String)> {
    let (number, quote) = quote.said();
    let text = sources.source(number)?;
    let piece = pieces.get(number.checked_sub(1)?)?;
    // Only the message has its lines. If something in it is private, it isn't used.
    let lines = Some(piece.text.expose()).filter(|lines| one_line(lines) == text);
    Some((piece.speaker.as_ref(), sentences(lines.unwrap_or(text), quote)))
}

/// The sentences, each with the name of who said it, and whether something of them is missing.
fn in_their_words(
    sentences: &[(Option<&Sensitive>, String)],
    speakers: &[(&Sensitive, Option<UserId>)],
) -> (String, bool) {
    let mut said: Vec<String> = Vec::new();
    for (speaker, text) in sentences {
        let text = format!("\"{}\"", with_names(text, speakers));
        let text = match speaker {
            Some(name) => format!("{}: {text}", one_line(name.expose())),
            None => text,
        };
        if !said.contains(&text) {
            said.push(text);
        }
    }
    cut_words(said.join(" "), MAX_TEXT_CHARS)
}

/// How a text begins that says nothing of its subject.
const VAGUE_STARTS: [&str; 24] = [
    "this", "that", "these", "those", "he", "she", "his", "her", "their", "yes", "no", "on", "at",
    "in", "to", "from", "for", "by", "with", "until", "before", "after", "same", "also",
];
/// Words that stand for something said elsewhere.
const VAGUE_WORDS: [&str; 7] = ["it", "its", "they", "them", "both", "there", "one"];

/// Whether a text may need another one to be understood. Rather too often: then it keeps its longer wording.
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

/// The text with what it is about in front, if it doesn't say so.
fn standing_alone(text: String, about: &[About]) -> String {
    if names_one_of(&text, about) {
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
/// `people` are those who said something.
pub async fn write(
    app: &App,
    officer: UserId,
    sections: Vec<Section>,
    people: &[&Sensitive],
) -> Result<Notes> {
    let found = Notes { summary: None, sections };
    if found.sections.is_empty() {
        return Ok(found);
    }
    let found = found.within(CHUNK_CHARS);
    let mut last = None;
    for task in [&NOTES, &SHORT_NOTES] {
        let mut sources = Sources::new(&*app.services.redactor, Audience::Person(officer))?;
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
        let notes = apply(&found, written, people);
        if notes.longest().is_none() {
            return Ok(notes);
        }
        last = Some(notes);
    }
    Ok(last.unwrap_or_else(|| found.without_points()).shorten())
}

/// Takes only the wording from the model. Whose, when, how certain and about what it is stays as it was
/// found, and what it has no line for is counted. Without any line, what was found stands for itself.
fn apply(found: &Notes, written: Written, people: &[&Sensitive]) -> Notes {
    // Nothing that wasn't found, above all nobody who has to do it.
    let says_no_more = |text: &str, proof: &str, items: &[&Item]| {
        let about = items.iter().flat_map(|item| &item.about);
        let names: Vec<_> =
            about.flat_map(|it| [it.called.as_deref(), it.name()]).flatten().collect();
        has_numbers_of(text, proof)
            && has_days_of(text, proof, &names)
            && !names_another(text, &normal(proof), &[], people)
    };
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
        let is_good = !item.is_quoted
            && !text.is_empty()
            && names.all(|name| has(&text, name) || !has(&item.text, name))
            && (names_one_of(&text, &item.about) || !is_vague(&text) || is_vague(&item.text))
            && text.chars().count() <= item.text.chars().count().max(MAX_NAME_CHARS)
            && says_no_more(&text, &item.all(), &[item])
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
    let proof = sources.iter().map(|item| item.all()).collect::<Vec<_>>().join("\n");
    let summary = Some(one_line(&written.summary.text)).filter(|text| {
        !text.is_empty()
            && !sources.is_empty()
            // It stands on top without a mark, so nothing in it may be open.
            && sources.iter().all(|item| item.status == Status::Decided && !item.is_quoted)
            && count(text) <= MAX_SUMMARY_WORDS
            && says_no_more(text, &proof, &sources)
            && is_negated(text) == is_negated(&proof)
    });
    Notes { summary, sections }.without_points()
}

fn count(text: &str) -> usize {
    text.split_whitespace().filter(|word| word.contains(char::is_alphanumeric)).count()
}

impl Notes {
    /// In the order in which they are read, and without what has nothing to say.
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
        self.items.iter().map(Item::words).sum()
    }
}

impl Item {
    /// With what the dashboard shows beside the text: how certain it is, whose, and by when.
    fn words(&self) -> usize {
        let more = [&self.owner, &self.due].into_iter().flatten();
        let unsure = if self.unsure.is_empty() { 0 } else { 3 };
        1 + count(&self.text) + more.map(|text| count(text)).sum::<usize>() + unsure
    }

    /// The text, whose, and by when.
    fn all(&self) -> String {
        let more = [&self.owner, &self.due].into_iter().flatten().map(String::as_str);
        std::iter::once(&*self.text).chain(more).collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests;
