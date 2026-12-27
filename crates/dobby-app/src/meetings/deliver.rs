//! From what was said in a meeting to its draft on the dashboard: the same for every meeting, wherever its
//! text comes from. Of what was said nothing is stored. Finished notes are, only until the dashboard has them.

use super::{
    about::{self, Topic},
    notes::{self, Item, Kind, Notes, Section, Status},
    transcript::Transcript,
};
use crate::{App, features::tasks::plain, memory::sources::one_line};
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    ids::UserId,
    ports::dashboard::{
        Certainty, Filing, MeetingResult, NoteAnswer, NoteEnd, NoteItem, NoteItemKind, NoteTarget,
    },
};
use dobby_store::meetings::UnsentNotes;
use jiff::Timestamp;
use tokio::time::Instant;

/// How often in a row they begin anew because what was said changed, before that waits for an hour.
const MAX_CHANGES: u32 = 3;

/// Where the text of a meeting comes from. It is read again right before the notes are sent, because what
/// was changed or deleted meanwhile must not be in them.
#[async_trait]
pub trait Source: Send + Sync {
    async fn read(&self, app: &App) -> Result<Transcript>;
}

/// One that cannot change any more, such as that of a recording.
#[async_trait]
impl Source for Transcript {
    async fn read(&self, _: &App) -> Result<Transcript> {
        Ok(self.clone())
    }
}

/// A meeting that is a draft on the dashboard already.
#[derive(Clone, Debug)]
pub struct Draft {
    /// Whose meeting it is.
    pub officer: UserId,
    /// The dashboard's ID of the meeting.
    pub id: String,
    /// What it was started for: it gets what is said without naming anything else.
    pub about: Option<Topic>,
    /// If the dashboard doesn't know them yet.
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    /// Finished notes that the dashboard doesn't have by then are deleted: 24 hours after the end.
    pub give_up_at: Timestamp,
}

/// What was done for one meeting. It holds what people said, so it is only ever in memory: after a restart,
/// begin with a new one.
#[derive(Default)]
pub struct Progress {
    transcript: Transcript,
    /// By chunk.
    found: Vec<Vec<Item>>,
    /// Once everything was found.
    sections: Option<Vec<Section>>,
    is_written: bool,
    changes: u32,
}

impl Progress {
    /// The notes are finished and kept, so only sending them is left.
    pub const fn is_written(&self) -> bool {
        self.is_written
    }

    fn begin_anew(&mut self) {
        *self = Self { changes: self.changes, ..Self::default() };
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// The draft has its notes.
    Filed {
        /// Its page.
        url: String,
        has_notes: bool,
    },
    /// The dashboard wants no notes for it any more. Keep nothing of what was said.
    Over(NoteEnd),
    /// Time is up. Go on soon, with the same progress.
    GoOn,
    /// What was said changes all the time. Try again in an hour.
    Wait,
}

/// Writes the notes and files them in the draft. No request to the model begins after `until`; call it again
/// then, and after an error, with the same progress, so that nothing is asked twice. Finished notes survive a
/// restart, and are sent with the same key until the dashboard answers.
pub async fn deliver(
    app: &App,
    draft: &Draft,
    source: &dyn Source,
    progress: &mut Progress,
    until: Instant,
) -> Result<Delivery> {
    let meetings = app.services.store.meetings();
    let transcript = source.read(app).await?.shorten();
    if let Some(unsent) = meetings.unsent_notes(&draft.id, app.now()).await? {
        if unsent.made_from == transcript.version() {
            progress.is_written = true;
            return send(app, draft, unsent, progress).await;
        }
        meetings.delete_notes(&draft.id).await?;
    }
    progress.is_written = false;
    if progress.transcript != transcript {
        progress.begin_anew();
        progress.transcript = transcript;
    }
    let Some(result) = write(app, draft, progress, until).await? else { return Ok(Delivery::GoOn) };
    if source.read(app).await?.shorten() != progress.transcript {
        progress.changes += 1;
        progress.begin_anew();
        let is_often = progress.changes.is_multiple_of(MAX_CHANGES);
        return Ok(if is_often { Delivery::Wait } else { Delivery::GoOn });
    }
    let unsent = UnsentNotes { key: key()?, made_from: progress.transcript.version(), result };
    meetings.keep_notes(&draft.id, unsent.clone(), draft.give_up_at).await?;
    progress.is_written = true;
    send(app, draft, unsent, progress).await
}

/// Sends finished notes again, for a meeting whose transcript is gone, as after a restart. `None` if there are
/// none.
pub async fn deliver_unsent(app: &App, draft: &Draft) -> Result<Option<Delivery>> {
    match app.services.store.meetings().unsent_notes(&draft.id, app.now()).await? {
        Some(unsent) => send(app, draft, unsent, &mut Progress::default()).await.map(Some),
        None => Ok(None),
    }
}

/// `None` if time is up.
async fn write(
    app: &App,
    draft: &Draft,
    progress: &mut Progress,
    until: Instant,
) -> Result<Option<MeetingResult>> {
    let chunks = progress.transcript.chunks();
    while let Some(chunk) = chunks.get(progress.found.len()) {
        if Instant::now() >= until {
            return Ok(None);
        }
        let found = notes::find(app, draft.officer, &progress.transcript, chunk.clone()).await?;
        progress.found.push(found);
    }
    let sections = match &progress.sections {
        Some(sections) => sections.clone(),
        None => {
            let items = progress.found.iter().flatten().cloned().collect();
            let topics = about::topics(app, draft.officer).await.unwrap_or_else(|error| {
                tracing::warn!(%error, "a meeting's notes can't be matched to events");
                vec![]
            });
            notes::group(items, draft.about.as_ref(), &topics)
        }
    };
    progress.sections = Some(sections.clone());
    if Instant::now() >= until {
        return Ok(None);
    }
    let notes = notes::write(app, draft.officer, sections).await?;
    result(app, draft, &progress.transcript, notes).await.map(Some)
}

/// Whatever the dashboard answers, nothing is kept then. After an error, everything is.
async fn send(
    app: &App,
    draft: &Draft,
    unsent: UnsentNotes,
    progress: &mut Progress,
) -> Result<Delivery> {
    let UnsentNotes { key, result, .. } = unsent;
    let by = Filing::new(draft.officer, &key);
    let answer = app.services.dashboard.file_meeting_result(by, &draft.id, &result).await?;
    *progress = Progress::default();
    if let Err(error) = app.services.store.meetings().delete_notes(&draft.id).await {
        // They expire, and then they are deleted again.
        tracing::warn!(%error, "notes that the dashboard has are not deleted yet");
    }
    Ok(match answer {
        NoteAnswer::Now(note) => {
            let has_notes = !result.summary.is_empty() || !result.items.is_empty();
            Delivery::Filed { url: note.url, has_notes }
        }
        NoteAnswer::Over(end) => Delivery::Over(end),
    })
}

/// A new one for each request that isn't a repeat.
pub(super) fn key() -> Result<String> {
    let random = || {
        getrandom::u64()
            .map_err(|error| Error::internal("asking the system for randomness").caused_by(error))
    };
    Ok(format!("meeting-{:016x}{:016x}", random()?, random()?))
}

async fn result(
    app: &App,
    draft: &Draft,
    transcript: &Transcript,
    notes: Notes,
) -> Result<MeetingResult> {
    let zone = app.time_zone().await?;
    let too_long = transcript.gaps.iter().map(|gap| {
        let from = gap.from.to_zoned_datetime(zone.clone()).strftime("%H:%M");
        format!("The meeting was too long for Dobby: what came after {from} is not in the notes.")
    });
    let left_out: usize = notes.sections.iter().map(|section| section.left_out).sum();
    let items: Vec<NoteItem> =
        notes.sections.iter().flat_map(|section| &section.items).filter_map(note_item).collect();
    let left_out = left_out + items.len().saturating_sub(MeetingResult::MAX_ITEMS);
    let left_out = (left_out > 0)
        .then(|| format!("Left out to keep the notes short, the least certain first: {left_out}."));
    let gaps = too_long.chain(left_out).take(MeetingResult::MAX_GAPS);
    Ok(MeetingResult {
        starts_at: draft.starts_at,
        ends_at: draft.ends_at,
        attendee_ids: attendees(app, transcript).await,
        // The one field that is Markdown.
        summary: notes.summary.map(|text| plain(&bare(&text))).unwrap_or_default(),
        gaps: gaps.map(|gap| cut(&gap, MeetingResult::MAX_GAP)).collect(),
        items: items.into_iter().take(MeetingResult::MAX_ITEMS).collect(),
    })
}

/// The officers who said something, as far as anyone can tell. Without them, the notes are still good.
async fn attendees(app: &App, transcript: &Transcript) -> Vec<String> {
    let spoke = |person: UserId| transcript.pieces.iter().any(|piece| piece.author == Some(person));
    if transcript.pieces.iter().all(|piece| piece.author.is_none()) {
        return vec![];
    }
    let officers = app.services.dashboard.officers().await.unwrap_or_else(|error| {
        tracing::warn!(%error, "a meeting's notes don't say who was there");
        vec![]
    });
    let there = officers.into_iter().filter(|it| it.active && it.discord_id.is_some_and(spoke));
    there.map(|officer| officer.id).take(MeetingResult::MAX_ATTENDEES).collect()
}

fn note_item(item: &Item) -> Option<NoteItem> {
    let kind = match item.kind {
        Kind::Decision => NoteItemKind::Decision,
        Kind::Change => NoteItemKind::Update,
        Kind::Task => NoteItemKind::Task,
        Kind::Point => return None,
    };
    let certainty = match item.status {
        Status::Decided => Certainty::Decided,
        Status::Proposed => Certainty::Proposed,
        Status::Unclear => Certainty::Unclear,
    };
    let detail = |text: &Option<String>| {
        let text = bare(text.as_ref()?);
        (!text.is_empty()).then(|| cut(&text, NoteItem::MAX_DETAIL))
    };
    let targets = || item.about.iter().filter_map(|about| Some(&about.topic.as_ref()?.target));
    let events = targets().filter_map(|target| match target {
        NoteTarget::Event(id) => Some(id.clone()),
        NoteTarget::Project(_) => None,
    });
    let projects = targets().filter_map(|target| match target {
        NoteTarget::Project(id) => Some(id.clone()),
        NoteTarget::Event(_) => None,
    });
    let text = cut(&bare(&item.text), NoteItem::MAX_TEXT);
    (!text.is_empty()).then(|| NoteItem {
        kind,
        certainty,
        text,
        owner: detail(&item.owner),
        due: detail(&item.due),
        event_ids: events.take(NoteItem::MAX_LINKS).collect(),
        project_ids: projects.take(NoteItem::MAX_LINKS).collect(),
    })
}

/// On one line, without links, mentions and Markdown: a plain sentence for a page that shows it as it is.
fn bare(text: &str) -> String {
    let mut words = Vec::new();
    for word in one_line(text).split(' ') {
        let lower = word.to_lowercase();
        let word: String = if lower.contains("://") || lower.contains("www.") {
            "(link)".into()
        } else if word.contains("<@") {
            "someone".into()
        } else if word.contains("<#") {
            "a channel".into()
        } else {
            word.chars().filter(|c| !"\\*`~|<>[]".contains(*c)).collect()
        };
        // Between letters it is part of a name.
        let word = word.trim_matches('_');
        let is_mark =
            words.is_empty() && !word.is_empty() && word.chars().all(|c| "#-+".contains(c));
        if !word.is_empty() && !is_mark {
            words.push(word.to_owned());
        }
    }
    words.join(" ")
}

fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let short: String = text.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", short.trim_end())
}

#[cfg(test)]
mod tests;
