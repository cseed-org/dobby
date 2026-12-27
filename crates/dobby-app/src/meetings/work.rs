//! Writing the notes of ended meetings, one after the other, and trying again for a day.

use super::{
    about::{self, Topic},
    notes::{self, Item, Notes, Section},
    transcript::{self, Gap, Transcript},
};
use crate::{
    App, agent,
    features::tasks::may_be_told,
    jobs::JobHandler,
    memory::{is_model_away, links::Links},
};
use async_trait::async_trait;
use dobby_core::{
    ErrorKind, Result,
    ids::MeetingId,
    output::Message,
    ports::discord::{ChannelPlace, Destination},
};
use dobby_store::{ClaimedJob, NewJob, meetings::Meeting};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// Right after a meeting, and to go on.
pub const JOB: &str = "meeting_notes";
/// For what a run could not do, also after a restart.
pub const HOURLY: &str = "meeting_notes_hourly";
/// Then Dobby gives up.
const LONGEST_WAIT: SignedDuration = SignedDuration::from_hours(24);
/// The model's endpoint may need ten minutes to wake up, so the first tries are close together.
const WAKING: SignedDuration = SignedDuration::from_hours(1);
const TRY_AGAIN: SignedDuration = SignedDuration::from_mins(5);
const GO_ON: SignedDuration = SignedDuration::from_mins(1);
/// How often the notes of one meeting may fail on their own before Dobby gives up.
const MAX_FAILURES: u32 = 3;
/// How often in a row they begin anew because someone changed a message, before that waits for an hour.
const MAX_CHANGES: u32 = 3;
/// A run stops itself after this long. At five minutes its runner would.
const LONGEST_RUN: Duration = Duration::from_secs(270);
/// No other request begins after this long, so that the last one has time.
const LAST_START: Duration = Duration::from_secs(2 * 60);

const NOTHING: &str = "**Notes of this meeting**\nDobby found nothing to note: nothing was decided, changed or taken on.";
const GIVEN_UP: &str = "Dobby couldn't write the notes of the last meeting here. The messages are still in this \
                        channel.";

/// Handles [`JOB`] and [`HOURLY`]; a clone shares what it knows.
#[derive(Clone, Default)]
pub struct WriteNotes(Arc<Mutex<HashMap<MeetingId, Progress>>>);

/// What was done for one meeting. It holds what people said, so it is only in memory: a restart begins
/// anew.
#[derive(Clone, Default)]
struct Progress {
    transcript: Transcript,
    /// The parts that were read, in order and without a hole between them.
    read: Vec<Part>,
    /// Those that weren't yet, and whether each is only half of one. `None` if that has to be worked out.
    todo: Option<VecDeque<(Range<usize>, bool)>>,
    /// Once everything was found.
    sections: Option<Vec<Section>>,
    written: Option<Notes>,
    failures: u32,
    changes: u32,
}

#[derive(Clone)]
struct Part {
    pieces: Range<usize>,
    found: Vec<Item>,
    /// If it holds too much for one answer.
    gap: Option<Gap>,
}

impl Progress {
    /// Goes on with what is there now. The first parts in which nobody changed anything aren't read again.
    fn follow(self, transcript: Transcript) -> Self {
        let Self { transcript: before, mut read, failures, changes, .. } = self;
        let is_same = |part: &Part| {
            let now = transcript.pieces.get(part.pieces.clone());
            now.is_some() && now == before.pieces.get(part.pieces.clone())
        };
        let same = read.iter().take_while(|part| is_same(part)).count();
        read.truncate(same);
        Self { transcript, read, failures, changes, ..Self::default() }
    }

    fn not_read(&self) -> VecDeque<(Range<usize>, bool)> {
        let start = self.read.last().map_or(0, |part| part.pieces.end);
        self.transcript.chunks(start).into_iter().map(|part| (part, false)).collect()
    }
}

/// What comes next for a meeting that isn't done.
enum Next {
    Done,
    InAMinute,
    InAnHour,
}

impl WriteNotes {
    fn known(&self) -> MutexGuard<'_, HashMap<MeetingId, Progress>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn write_one(&self, app: &App, meeting: &Meeting, started: Instant) -> Result<Next> {
        let ended_at = meeting.ended_at.unwrap_or(meeting.ends_at);
        let Some(place) = meeting.place else { return Ok(Next::Done) };
        if app.now().duration_since(ended_at) >= LONGEST_WAIT {
            return self.give_up(app, meeting.id, place).await;
        }
        let failed = match self.steps(app, meeting, place, started).await {
            Ok(next) => return Ok(next),
            Err(error) => error,
        };
        tracing::warn!(meeting = %meeting.id, error = %failed, "a meeting's notes have to wait");
        let kind = failed.kind();
        if matches!(kind, ErrorKind::NotFound | ErrorKind::NotAllowed) {
            // Perhaps someone changes that within the day.
            return Ok(Next::InAnHour);
        }
        // A limit that is reached, or a service that is away, says nothing about this meeting.
        let may_pass = is_model_away(kind) || kind.may_pass();
        if agent::is_unusable(&failed) || !may_pass {
            let failures = {
                let mut known = self.known();
                let progress = known.entry(meeting.id).or_default();
                progress.failures += 1;
                progress.failures
            };
            if failures >= MAX_FAILURES {
                return self.give_up(app, meeting.id, place).await;
            }
        }
        Ok(Next::InAnHour)
    }

    async fn give_up(&self, app: &App, id: MeetingId, place: ChannelPlace) -> Result<Next> {
        self.known().remove(&id);
        if app.services.store.meetings().finish(id, false).await? {
            tracing::warn!(meeting = %id, "giving up on a meeting's notes");
            let to = Destination::Channel(place.id);
            if let Err(error) = app.services.discord.send(to, &Message::new(GIVEN_UP)).await {
                tracing::warn!(%error, "a channel wasn't told that a meeting has no notes");
            }
        }
        Ok(Next::Done)
    }

    /// Without notes, and without a word: it is the channel for Instagram messages now.
    async fn leave(&self, app: &App, id: MeetingId) -> Result<Next> {
        self.known().remove(&id);
        app.services.store.meetings().finish(id, false).await?;
        tracing::info!(meeting = %id, "no notes of a meeting where Instagram messages arrive");
        Ok(Next::Done)
    }

    /// Keeps each answer of the model, so that a slow one is not asked for the same again.
    async fn steps(
        &self,
        app: &App,
        meeting: &Meeting,
        place: ChannelPlace,
        started: Instant,
    ) -> Result<Next> {
        let is_late = || started.elapsed() >= LAST_START;
        let id = meeting.id;
        let save = |progress: &Progress| self.known().insert(id, progress.clone());
        let mut progress = self.known().get(&id).cloned().unwrap_or_default();
        let Some(transcript) = read(app, meeting, place).await? else {
            return self.leave(app, id).await;
        };
        if progress.transcript != transcript {
            progress = progress.follow(transcript);
            save(&progress);
        }
        let mut todo = progress.todo.clone().unwrap_or_else(|| progress.not_read());
        while let Some((part, is_half)) = todo.front().cloned() {
            if is_late() {
                return Ok(Next::InAMinute);
            }
            let found = notes::find(app, place, &progress.transcript, part.clone()).await;
            todo.pop_front();
            match found {
                Ok(found) => progress.read.push(Part { pieces: part, found, gap: None }),
                Err(error) if agent::is_cut_off(&error) => {
                    // Less text, fewer statements. What still is too much must not cost the other parts.
                    let halves = progress.transcript.halves(&part).filter(|_| !is_half);
                    match halves {
                        Some([first, second]) => {
                            todo.push_front((second, true));
                            todo.push_front((first, true));
                        }
                        None => {
                            let gap = progress.transcript.gap(&part);
                            progress.read.push(Part { pieces: part, found: vec![], gap });
                        }
                    }
                }
                Err(error) => return Err(error),
            }
            progress.todo = Some(todo.clone());
            save(&progress);
        }
        let about =
            meeting.target.clone().map(|target| Topic { target, name: meeting.title.clone() });
        let sections = match progress.sections.take() {
            Some(sections) => sections,
            None => {
                let found = progress.read.iter().flat_map(|part| &part.found).cloned().collect();
                notes::group(found, about.as_ref(), &topics(app, meeting).await)
            }
        };
        progress.sections = Some(sections.clone());
        let written = match progress.written.take() {
            Some(written) => written,
            None if is_late() => {
                save(&progress);
                return Ok(Next::InAMinute);
            }
            None => {
                let gaps = progress.read.iter().filter_map(|part| part.gap).collect();
                notes::write(app, place, meeting, &progress.transcript, sections, gaps).await?
            }
        };
        progress.written = Some(written.clone());
        save(&progress);
        // What was changed or deleted meanwhile must not be in them.
        let Some(now) = read(app, meeting, place).await? else {
            return self.leave(app, id).await;
        };
        if now != progress.transcript {
            progress.changes += 1;
            let is_often = progress.changes.is_multiple_of(MAX_CHANGES);
            save(&progress.follow(now));
            return Ok(if is_often { Next::InAnHour } else { Next::InAMinute });
        }
        let message = if written.is_empty() {
            Message::new(NOTHING)
        } else {
            let links = Links::new(app, None).await?;
            // The full name of a draft event is for officers.
            let may_name = app.only_officers_see(place.id).await?;
            let transcript = &progress.transcript;
            let is_public = match &meeting.target {
                Some(target) => may_name || about::is_public(app, meeting.organizer, target).await,
                None => true,
            };
            let about = about.as_ref().filter(|_| is_public);
            notes::message(&written, about, transcript, place, &links, may_name)
        };
        // Shown twice, should Dobby stop right here, is better than never.
        app.services.discord.send(Destination::Channel(place.id), &message).await?;
        app.services.store.meetings().finish(id, true).await?;
        self.known().remove(&id);
        Ok(Next::Done)
    }
}

/// `None` if Dobby takes no notes there any more: an admin can choose the channel for Instagram messages at any
/// time.
async fn read(app: &App, meeting: &Meeting, place: ChannelPlace) -> Result<Option<Transcript>> {
    if !may_be_told(app, place).await? {
        return Ok(None);
    }
    transcript::read(app, meeting).await.map(Some)
}

/// The events and projects that the notes can be about. Without the dashboard, only what was said counts.
async fn topics(app: &App, meeting: &Meeting) -> Vec<Topic> {
    about::topics(app, meeting.organizer).await.unwrap_or_else(|error| {
        tracing::warn!(%error, "a meeting's notes can't be matched to events");
        vec![]
    })
}

#[async_trait]
impl JobHandler for WriteNotes {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let started = Instant::now();
        let waiting = app.services.store.meetings().without_notes().await?;
        self.known().retain(|id, _| waiting.iter().any(|meeting| meeting.id == *id));
        let mut next_run: Option<Timestamp> = None;
        for meeting in waiting {
            let left = LONGEST_RUN.saturating_sub(started.elapsed());
            let work = tokio::time::timeout(left, self.write_one(app, &meeting, started));
            let next = match work.await {
                Ok(next) => next?,
                Err(_) => {
                    tracing::warn!(meeting = %meeting.id, "writing a meeting's notes took too long");
                    Next::InAnHour
                }
            };
            let ended_at = meeting.ended_at.unwrap_or(meeting.ends_at);
            let is_new = app.now().duration_since(ended_at) < WAKING;
            let wait = match next {
                Next::Done => continue,
                Next::InAMinute => GO_ON,
                Next::InAnHour if is_new => TRY_AGAIN,
                Next::InAnHour => continue,
            };
            let at = app.now() + wait;
            next_run = Some(next_run.map_or(at, |known| known.min(at)));
        }
        match next_run {
            Some(at) => plan(app, at).await,
            None => Ok(()),
        }
    }
}

/// At most one such run waits.
pub async fn plan(app: &App, at: Timestamp) -> Result<()> {
    let run = NewJob {
        name: JOB,
        key: JOB.to_owned(),
        occurrence: at,
        run_at: at,
        payload: Value::Null,
        max_attempts: 1,
    };
    app.services.store.jobs().add_unless_waiting(vec![run]).await
}
