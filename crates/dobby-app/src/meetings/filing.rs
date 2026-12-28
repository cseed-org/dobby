//! Filing the notes of recordings in their drafts on the dashboard, and trying again for a day.

use super::{
    about::Topic,
    deliver::{self, Delivery, Draft, Progress, Source},
    recording::NOTES_WAIT,
    transcript::{Gap, Missing, Piece, Transcript},
    work::{
        COLD_START, GO_ON, LAST_START, LONGEST_ABANDONED, LONGEST_RUN, MAX_FAILURES, NOTHING,
        READY, SAY_AGAIN, TRY_AGAIN, WAITS, WAKING, say_state, tell, with_link,
    },
};
use crate::{App, agent, jobs::JobHandler, memory::is_model_away};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    ids::RecordingId,
    output::Message,
    ports::dashboard::{NoteAnswer, NoteEnd, NoteTarget, Recording as Stage},
};
use dobby_store::{
    ClaimedJob, NewJob,
    recordings::{GapReason, Recording, RecordingState},
};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};
use tokio::{sync::Mutex, time::Instant};

/// Right after a recording, and to go on.
pub const JOB: &str = "recording_notes";
/// For what a run could not do, also after a restart.
pub const HOURLY: &str = "recording_notes_hourly";

const NOT_HEARD: &str = "Dobby couldn't turn the sound of your meeting into text, so there are no notes. Nothing of it is \
                         kept. You can write them yourself on the officer dashboard.";
const GIVEN_UP: &str = "Dobby couldn't make the notes of your recorded meeting. Nothing of it is kept. You can write them \
                        yourself on the officer dashboard.";
/// The dashboard shows these to the officer.
const FAILED_SOUND: &str = "Dobby couldn't turn the sound of this meeting into text.";
const FAILED_NOTES: &str = "Dobby couldn't write the notes.";

/// Of one recording. Only in memory: after a restart, the text is read from the database again.
#[derive(Default)]
struct Work {
    progress: Progress,
    failures: u32,
    /// When the dashboard last heard that Dobby is at it.
    said_at: Option<Timestamp>,
    /// Since when Dobby is at it. A recording that ended by itself can have ended long before.
    since: Option<Timestamp>,
}

/// What comes next for a recording that isn't done.
enum Next {
    Done,
    InAMinute,
    InAnHour,
}

/// Handles [`JOB`] and [`HOURLY`]; a clone shares what it knows.
#[derive(Clone, Default)]
pub struct FileNotes(Arc<Mutex<HashMap<RecordingId, Work>>>);

impl FileNotes {
    /// Whether anything that was said is in memory between two runs.
    pub async fn holds_text(&self) -> bool {
        self.0.lock().await.values().any(|work| work.progress.holds_text())
    }
}

/// What was said in a recording. It is read right before the notes are filed too, and then the officer must
/// still be one.
struct Heard<'a>(&'a Recording);

#[async_trait]
impl Source for Heard<'_> {
    async fn read(&self, app: &App) -> Result<Transcript> {
        if !is_officer(app, self.0).await? {
            return Err(Error::new(ErrorKind::NotAllowed, "reading a recording for its notes"));
        }
        let recordings = app.services.store.recordings();
        let at = |ms: u64| {
            self.0.started_at + SignedDuration::from_millis(i64::try_from(ms).unwrap_or(0))
        };
        let mut transcript = Transcript::default();
        for said in recordings.text(self.0.id).await? {
            let at = at(said.start_ms);
            let text = said.text;
            transcript.pieces.push(Piece { at, speaker: None, author: None, text, source: None });
        }
        for gap in recordings.gaps(self.0.id).await? {
            let why = match gap.why {
                GapReason::Paused => Missing::Paused,
                GapReason::Away => Missing::NotHeard,
                GapReason::Lost => Missing::Lost,
            };
            let (from, until) = (at(gap.from_ms), Some(at(gap.to_ms)));
            transcript.gaps.push(Gap { from, until, why });
        }
        // From then on its text is deleted, and what was just read may be only a part.
        if app.now() >= give_up_at(self.0) {
            return Err(Error::new(ErrorKind::Expired, "reading a recording for its notes"));
        }
        Ok(transcript)
    }
}

/// An error if nobody can tell.
async fn is_officer(app: &App, recording: &Recording) -> Result<bool> {
    Ok(app.access_level(recording.officer, None).await? >= AccessLevel::Officer)
}

async fn file(app: &App, recording: &Recording, work: &mut Work, started: Instant) -> Result<Next> {
    if recording.state != RecordingState::Heard {
        return settle(app, recording, work).await;
    }
    if app.now() >= give_up_at(recording) {
        return give_up(app, recording, work).await;
    }
    let failed = match is_officer(app, recording).await {
        Ok(true) => match steps(app, recording, work, started).await {
            Ok(next) => return Ok(next),
            Err(error) => error,
        },
        Ok(false) => return refuse(app, recording).await,
        // Nobody knows, so nothing is sent.
        Err(error) => error,
    };
    // It may have failed because one of these changed meanwhile.
    if app.now() >= give_up_at(recording) {
        return give_up(app, recording, work).await;
    }
    if matches!(is_officer(app, recording).await, Ok(false)) {
        return refuse(app, recording).await;
    }
    tracing::warn!(recording = %recording.id, error = %failed, "a recording's notes have to wait");
    let kind = failed.kind();
    // Perhaps someone changes that within the day. A limit that is reached, or a service that is away, says
    // nothing about this recording either.
    let may_pass = matches!(kind, ErrorKind::NotFound | ErrorKind::NotAllowed)
        || is_model_away(kind)
        || kind.may_pass();
    if agent::is_unusable(&failed) || !may_pass {
        work.failures += 1;
        if work.failures >= MAX_FAILURES {
            return give_up(app, recording, work).await;
        }
    }
    Ok(Next::InAnHour)
}

/// Asks first whether the draft still waits, so that nothing goes to the model for one that doesn't.
async fn steps(
    app: &App,
    recording: &Recording,
    work: &mut Work,
    started: Instant,
) -> Result<Next> {
    let (officer, id) = (recording.officer, &recording.meeting);
    let note = match app.services.dashboard.meeting_note(officer, id).await {
        Ok(NoteAnswer::Now(note)) => *note,
        Ok(NoteAnswer::Over(_)) => return drop_all(app, recording).await,
        Err(error) => return Err(waits(app, recording, error).await),
    };
    if note.recording == Some(Stage::Done)
        && app.services.store.meetings().unsent_notes(id, app.now()).await?.is_none()
    {
        // Dobby stopped right after the dashboard took them. New ones would replace what the officer sees.
        return filed(app, recording, Message::new(READY), &note.url).await;
    }
    let Some(draft) = note.draft else { return drop_all(app, recording).await };
    if work.said_at.is_none_or(|said_at| app.now().duration_since(said_at) >= SAY_AGAIN) {
        match say_state(app, officer, id, Stage::Processing, None).await {
            Ok(NoteAnswer::Over(NoteEnd::Done) | NoteAnswer::Now(_)) => {
                work.said_at = Some(app.now());
            }
            Ok(NoteAnswer::Over(_)) => return drop_all(app, recording).await,
            Err(error) => {
                tracing::warn!(%error, "the dashboard doesn't know that notes are coming")
            }
        }
    }
    let about =
        draft.event.map(|event| Topic { target: NoteTarget::Event(event.id), name: event.name });
    let draft = Draft {
        officer,
        id: id.clone(),
        about,
        // When it really began.
        starts_at: Some(recording.started_at),
        ends_at: recording.ended_at,
        give_up_at: give_up_at(recording),
    };
    let until = started + LAST_START;
    match deliver::deliver(app, &draft, &Heard(recording), &mut work.progress, until).await {
        Ok(Delivery::Filed { url, has_notes }) => {
            let message = Message::new(if has_notes { READY } else { NOTHING });
            filed(app, recording, message, &url).await
        }
        // Whoever changed, shared or deleted it knows that.
        Ok(Delivery::Over(_)) => drop_all(app, recording).await,
        Ok(Delivery::GoOn) => Ok(Next::InAMinute),
        Ok(Delivery::Wait) => Ok(Next::InAnHour),
        Err(error) if work.progress.is_written() => Err(waits(app, recording, error).await),
        Err(error) => Err(error),
    }
}

/// The text goes first: a DM that fails must not keep it.
async fn filed(app: &App, recording: &Recording, message: Message, url: &str) -> Result<Next> {
    app.services.store.recordings().noted(recording.id).await?;
    tell(app, recording.officer, with_link(message, url)).await;
    Ok(Next::Done)
}

fn give_up_at(recording: &Recording) -> Timestamp {
    recording.ended_at.unwrap_or(recording.seen_at) + NOTES_WAIT
}

/// Whoever recorded it is no officer any more, so nobody may have the notes.
async fn refuse(app: &App, recording: &Recording) -> Result<Next> {
    let next = drop_all(app, recording).await?;
    let (officer, id) = (recording.officer, &recording.meeting);
    // Once is enough: after 28 hours the dashboard says so by itself.
    if let Err(error) = say_state(app, officer, id, Stage::Failed, Some(FAILED_NOTES)).await {
        tracing::warn!(%error, "the dashboard doesn't know that a recording has no notes");
    }
    Ok(next)
}

/// Nobody waits for the notes any more, or nobody may have them: nothing is kept.
async fn drop_all(app: &App, recording: &Recording) -> Result<Next> {
    app.services.store.meetings().delete_notes(&recording.meeting).await?;
    app.services.store.recordings().discard(recording.id, app.now()).await?;
    Ok(Next::Done)
}

async fn give_up(app: &App, recording: &Recording, work: &mut Work) -> Result<Next> {
    tracing::warn!(recording = %recording.id, "giving up on a recording's notes");
    app.services.store.recordings().give_up(recording.id).await?;
    settle(app, &Recording { state: RecordingState::GivenUp, ..recording.clone() }, work).await
}

/// Tells the dashboard and the officer that there are no notes, each until it is done once.
async fn settle(app: &App, recording: &Recording, work: &mut Work) -> Result<Next> {
    // The database has nothing of it any more, and the dashboard may be away for days.
    work.progress = Progress::default();
    app.services.store.meetings().delete_notes(&recording.meeting).await?;
    let (message, reason) = match recording.state {
        RecordingState::Failed => (NOT_HEARD, FAILED_SOUND),
        _ => (GIVEN_UP, FAILED_NOTES),
    };
    let (officer, id) = (recording.officer, &recording.meeting);
    let said = say_state(app, officer, id, Stage::Failed, Some(reason)).await;
    // It can have the notes: then only its answer got lost.
    let has_notes = matches!(said, Ok(NoteAnswer::Over(NoteEnd::Done)));
    let recordings = app.services.store.recordings();
    if recordings.hears_of_failure(recording.id).await? {
        tell(app, officer, Message::new(if has_notes { READY } else { message })).await;
    }
    let ended_at = recording.ended_at.unwrap_or(recording.seen_at);
    if let Err(error) = said
        && app.now().duration_since(ended_at) < LONGEST_ABANDONED
    {
        tracing::warn!(%error, "the dashboard doesn't know that a recording has no notes");
        return Ok(Next::InAnHour);
    }
    recordings.settle(recording.id).await?;
    Ok(Next::Done)
}

/// Says once that the dashboard is in the way, also after a restart.
async fn waits(app: &App, recording: &Recording, error: Error) -> Error {
    match app.services.store.recordings().hears_of_wait(recording.id).await {
        Ok(true) => {
            let message = Message::new(WAITS).then(" ").then(error.user_text());
            tell(app, recording.officer, message).await;
        }
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "an officer isn't told that a recording's notes wait"),
    }
    error
}

#[async_trait]
impl JobHandler for FileNotes {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let started = Instant::now();
        let mut known = self.0.lock().await;
        let waiting = app.services.store.recordings().unsettled().await?;
        known.retain(|id, _| waiting.iter().any(|recording| recording.id == *id));
        let (mut next_run, mut failure): (Option<Timestamp>, _) = (None, None);
        for recording in waiting {
            let work = known.entry(recording.id).or_default();
            let since = *work.since.get_or_insert(app.now());
            let left = LONGEST_RUN.saturating_sub(started.elapsed());
            let next = match tokio::time::timeout(left, file(app, &recording, work, started)).await
            {
                Ok(Ok(next)) => next,
                // The others get their turn all the same.
                Ok(Err(error)) => {
                    tracing::warn!(recording = %recording.id, %error, "a recording's notes failed");
                    failure = Some(error);
                    Next::InAnHour
                }
                Err(_) => {
                    tracing::warn!(recording = %recording.id, "writing a recording's notes took too long");
                    let is_soon = app.now().duration_since(since) < COLD_START;
                    if is_soon { Next::InAMinute } else { Next::InAnHour }
                }
            };
            let wait = match next {
                Next::Done => {
                    known.remove(&recording.id);
                    continue;
                }
                Next::InAMinute => GO_ON,
                Next::InAnHour if app.now().duration_since(since) < WAKING => TRY_AGAIN,
                Next::InAnHour => continue,
            };
            let at = app.now() + wait;
            next_run = Some(next_run.map_or(at, |known| known.min(at)));
        }
        if let Some(at) = next_run {
            plan(app, at).await?;
        }
        failure.map_or(Ok(()), Err)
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
