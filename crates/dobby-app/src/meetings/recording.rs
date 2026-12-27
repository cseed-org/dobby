//! The course of a recording: who may start it, its sound in numbered pieces, and its end.
//!
//! - The sound goes from the request straight to the speech to text and is never stored. What was said
//!   is in the database until the notes are made, at most [`TEXT_KEPT`].
//! - Pieces count once and in order. The browser keeps each one until Dobby has confirmed it.
//! - The club has one recording at a time: a small computer can't turn two into text.

use crate::{
    App, Feature,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{RecordingId, UserId},
    ports::{
        meeting_notes::{NotedMeeting, NotesProgress},
        transcriber::TranscriptionSession,
    },
    schedule::{MissedRun, Schedule},
    transcription::{SAMPLE_RATE, Segment},
};
use dobby_store::{
    ClaimedJob,
    recordings::{
        Begun, GapReason, NewRecording, Progress, Recording, RecordingGap, RecordingState,
        RecordingToken,
    },
};
use jiff::{SignedDuration, Timestamp};
use std::sync::{Arc, PoisonError};
use tokio::sync::{Mutex, OwnedMutexGuard};

pub const LONGEST: SignedDuration = SignedDuration::from_hours(3);
/// How long a browser may be away before the recording ends by itself.
pub const LONGEST_AWAY: SignedDuration = SignedDuration::from_mins(15);
pub const TEXT_KEPT: SignedDuration = SignedDuration::from_hours(24);
/// 10 seconds: twice what the recorder sends.
pub const LONGEST_PIECE: usize = 10 * SAMPLE_RATE as usize;

/// How often the dashboard is asked whether the officer may still record.
const ASK_AGAIN: SignedDuration = SignedDuration::from_mins(1);
/// Sound can't come from the future, but the two clocks are not exactly the same.
const CLOCKS_APART_MS: u64 = 30_000;
/// Less than this between two pieces is only how the browser rounds.
const SMALLEST_GAP_MS: u64 = 1_000;
/// Starting the speech to text can take this long, before the page says that it records.
const GETTING_READY_MS: u64 = 60_000;
/// After that many failures, the speech to text goes on without a piece.
const TRIES: u8 = 3;

/// The recording that is under way, as far as it is in memory.
#[derive(Default)]
pub(crate) struct Recorder {
    /// Held while a piece becomes text, and until the last word when a recording ends.
    live: Arc<Mutex<Option<Live>>>,
    asked: std::sync::Mutex<Option<(RecordingId, Timestamp)>>,
}

/// Whether the dashboard still waits for a recording's notes.
enum Wanted {
    Yes,
    /// The officer isn't one any more.
    NoMore,
    /// The meeting was deleted, shared or made private.
    Gone,
}

struct Live {
    id: RecordingId,
    /// `None` until the first piece, and after a failure.
    session: Option<Box<dyn TranscriptionSession>>,
    /// Where the session's sound stands: from which sample on it is at which millisecond.
    places: Vec<(u64, u64)>,
    samples: u64,
    /// The pieces before this one are with the speech to text, also if that could not be stored.
    pushed: u32,
    /// Not stored yet.
    text: Vec<Segment>,
    gaps: Vec<RecordingGap>,
    failures: u8,
}

/// Five seconds of sound: 16 kHz, mono, signed 16-bit.
pub struct Piece {
    pub number: u32,
    /// Where it starts, in milliseconds from the start of the recording.
    pub at_ms: u64,
    pub samples: Vec<i16>,
    /// Why there is nothing between it and the piece before, if there is a gap.
    pub gap: GapReason,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// All pieces before this one have arrived.
    Next(u32),
    /// Nothing more is taken.
    Ended,
}

impl App {
    /// Starts or goes on. The caller has checked that the officer confirmed everyone's consent. `None` if
    /// there is nothing for this officer to record.
    pub async fn begin_recording(&self, new: NewRecording) -> Result<Option<Begun>> {
        let noted = self.services.meeting_notes.meeting(new.officer, &new.meeting).await?;
        if noted.as_ref().and_then(NotedMeeting::to_record).is_none() {
            return Ok(None);
        }
        // One that nobody looked after any more must not be in the way.
        self.end_overdue_recording().await?;
        let begun = self.services.store.recordings().begin(new, self.now()).await?;
        let Begun::New(recording) = &begun else { return Ok(Some(begun)) };
        // The model takes a while to load. Without it, everyone would talk for nothing.
        let mut live = self.recorder.live.lock().await;
        match self.services.transcriber.start().await {
            Ok(session) => {
                *live = Some(Live { session: Some(session), ..Live::new(recording) });
                self.tell_progress(recording, NotesProgress::Recording).await;
                Ok(Some(begun))
            }
            Err(error) => {
                drop(live);
                self.drop_recording(recording.id).await?;
                Err(error)
            }
        }
    }

    pub async fn recording_of(&self, token: RecordingToken) -> Result<Option<Recording>> {
        self.services.store.recordings().of(token).await
    }

    /// Takes the next piece of sound. It ends what it began even if the browser hangs up, so that no piece
    /// is heard twice.
    pub async fn take_piece(&self, token: RecordingToken, piece: Piece) -> Result<Answer> {
        let app = self.clone();
        let taking = self.tasks.spawn(async move { app.take(token, piece).await });
        taking.await.map_err(|_| Error::internal("taking a piece of a recording"))?
    }

    async fn take(&self, token: RecordingToken, piece: Piece) -> Result<Answer> {
        let context = "taking a piece of a recording";
        if self.recording_goes_on(token).await?.is_none() {
            return Ok(Answer::Ended);
        }
        let mut live = self.recorder.live.lock().await;
        // Another piece may have come, or the end, while this one waited.
        let recordings = self.services.store.recordings();
        let Some(recording) = recordings.of(token).await?.filter(is_open) else {
            return Ok(Answer::Ended);
        };
        if piece.number != recording.next_piece {
            return Ok(Answer::Next(recording.next_piece));
        }
        let wrong = || Error::new(ErrorKind::InvalidInput, context);
        if piece.samples.is_empty() || piece.samples.len() > LONGEST_PIECE {
            return Err(wrong());
        }
        let at_ms = piece.at_ms.max(recording.heard_ms);
        let end_ms = at_ms + to_ms(piece.samples.len() as u64);
        let elapsed = self.now().duration_since(recording.started_at).as_millis();
        if end_ms > u64::try_from(elapsed).unwrap_or(0) + CLOCKS_APART_MS {
            return Err(wrong());
        }
        if live.as_ref().is_none_or(|live| live.id != recording.id) {
            *live = Some(Live::new(&recording));
        }
        let Some(live) = live.as_mut() else { return Err(Error::internal(context)) };
        if live.pushed == piece.number {
            // Getting ready at the start is no gap.
            let smallest = if piece.number == 0 { GETTING_READY_MS } else { SMALLEST_GAP_MS };
            if at_ms > recording.heard_ms + smallest {
                live.gap(recording.heard_ms, at_ms, piece.gap);
            }
            live.push(self, at_ms, &piece.samples).await?;
        }
        let progress = Progress {
            piece: piece.number,
            heard_ms: end_ms,
            gaps: live.gaps.clone(),
            text: live.text.clone(),
        };
        if !recordings.took(recording.id, progress, self.now()).await? {
            return Ok(Answer::Ended);
        }
        live.text.clear();
        live.gaps.clear();
        Ok(Answer::Next(piece.number + 1))
    }

    /// The browser is still there, for example during a pause.
    pub async fn recording_seen(&self, token: RecordingToken) -> Result<Answer> {
        let Some(recording) = self.recording_goes_on(token).await? else {
            return Ok(Answer::Ended);
        };
        self.services.store.recordings().seen(recording.id, self.now()).await?;
        Ok(Answer::Next(recording.next_piece))
    }

    /// Ends the officer's recording once all their pieces are here. `None` for `pieces` ends it anyway: the
    /// browser has no more.
    pub async fn stop_recording(
        &self,
        token: RecordingToken,
        pieces: Option<u32>,
    ) -> Result<Answer> {
        let Some(recording) = self.recording_of(token).await?.filter(is_open) else {
            return Ok(Answer::Ended);
        };
        if pieces.is_some_and(|pieces| pieces > recording.next_piece) {
            return Ok(Answer::Next(recording.next_piece));
        }
        self.end_recording(recording.id, Some(recording.officer)).await?;
        Ok(Answer::Ended)
    }

    /// The open recording of this cookie, unless it has to end now.
    async fn recording_goes_on(&self, token: RecordingToken) -> Result<Option<Recording>> {
        let Some(recording) = self.recording_of(token).await?.filter(is_open) else {
            return Ok(None);
        };
        if is_overdue(&recording, self.now()) {
            self.end_recording(recording.id, None).await?;
            return Ok(None);
        }
        match self.wanted(&recording).await {
            Wanted::Yes => Ok(Some(recording)),
            Wanted::NoMore => {
                self.end_recording(recording.id, None).await?;
                Ok(None)
            }
            Wanted::Gone => {
                self.drop_recording(recording.id).await?;
                Ok(None)
            }
        }
    }

    /// Asks the dashboard, at most once a minute. Only a clear no ends a recording: a meeting must not be
    /// lost because the dashboard is away. What was said goes to nobody but the dashboard, which checks
    /// again.
    async fn wanted(&self, recording: &Recording) -> Wanted {
        let now = self.now();
        {
            let mut asked = self.recorder.asked.lock().unwrap_or_else(PoisonError::into_inner);
            match *asked {
                Some((id, at)) if id == recording.id && now.duration_since(at) < ASK_AGAIN => {
                    return Wanted::Yes;
                }
                _ => *asked = Some((recording.id, now)),
            }
        }
        match self.services.meeting_notes.meeting(recording.officer, &recording.meeting).await {
            Ok(noted) if noted.as_ref().and_then(NotedMeeting::to_record).is_some() => Wanted::Yes,
            Ok(_) => Wanted::Gone,
            Err(error) if error.kind() == ErrorKind::NotAllowed => Wanted::NoMore,
            Err(error) => {
                tracing::warn!(%error, "the dashboard could not confirm a recording");
                Wanted::Yes
            }
        }
    }

    /// The tab shows it. The recording doesn't depend on that.
    async fn tell_progress(&self, recording: &Recording, progress: NotesProgress) {
        let what = match progress {
            NotesProgress::Recording => "recording",
            NotesProgress::Processing => "processing",
            NotesProgress::Failed(_) => "failed",
        };
        // With the time, because a restored database gives numbers again.
        let started = recording.started_at.as_millisecond();
        let key = format!("recording-{}-{started}-{what}", recording.id);
        let (officer, meeting) = (recording.officer, &recording.meeting);
        let told = self.services.meeting_notes.set_progress(officer, meeting, progress, &key);
        if let Err(error) = told.await {
            tracing::warn!(%error, "the dashboard could not be told how far a recording is");
        }
    }

    /// The meeting was deleted, or its notes don't wait for Dobby any more: nothing of it is kept.
    async fn drop_recording(&self, id: RecordingId) -> Result<()> {
        // Also ends the speech to text, with what it heard.
        *self.recorder.live.lock().await = None;
        self.services.store.recordings().discard(id, self.now()).await
    }

    /// Takes no more sound. The rest becomes text in the background.
    async fn end_recording(&self, id: RecordingId, by: Option<UserId>) -> Result<()> {
        // A piece that is being taken still counts.
        let live = Arc::clone(&self.recorder.live).lock_owned().await;
        if self.services.store.recordings().stop(id, by, self.now()).await? {
            let app = self.clone();
            self.tasks.spawn(async move {
                if let Err(error) = app.write_down(id, live).await {
                    // The job tries again.
                    tracing::warn!(%error, "a recording's text could not be finished");
                }
            });
        }
        Ok(())
    }

    /// Gets the last of the text and lets the sound go.
    async fn write_down(
        &self,
        id: RecordingId,
        mut live: OwnedMutexGuard<Option<Live>>,
    ) -> Result<()> {
        let recordings = self.services.store.recordings();
        let Some(recording) = recordings.open().await?.filter(|open| open.id == id) else {
            return Ok(());
        };
        self.tell_progress(&recording, NotesProgress::Processing).await;
        let live = live.take().filter(|live| live.id == id);
        let Some(mut live) = live else {
            // Dobby was started again in the meantime, or no sound came at all.
            let heard_ms = recording.heard_ms;
            let lost = RecordingGap { from_ms: heard_ms, to_ms: heard_ms, why: GapReason::Lost };
            return self
                .finish_recording(&recording, Vec::new(), (heard_ms > 0).then_some(lost))
                .await;
        };
        let mut lost = live.gaps.pop();
        if let Some(session) = live.session.take() {
            match session.finish().await {
                Ok(rest) => live.hear(rest),
                Err(error) => {
                    tracing::warn!(%error, "the end of a recording could not become text");
                    lost = Some(live.lost_from_here());
                }
            }
        }
        self.finish_recording(&recording, live.text, lost).await
    }

    async fn finish_recording(
        &self,
        recording: &Recording,
        text: Vec<Segment>,
        gap: Option<RecordingGap>,
    ) -> Result<()> {
        let recordings = self.services.store.recordings();
        if recordings.finish(recording.id, text, gap).await? == RecordingState::Failed {
            let reason = "The sound of this meeting could not be turned into text.";
            self.tell_progress(recording, NotesProgress::Failed(reason)).await;
        }
        Ok(())
    }

    /// Ends the open recording if it is too long, nobody is there any more, or a restart interrupted its
    /// end.
    async fn end_overdue_recording(&self) -> Result<()> {
        let recordings = self.services.store.recordings();
        let Some(open) = recordings.open().await? else { return Ok(()) };
        if open.state == RecordingState::Recording {
            if is_overdue(&open, self.now()) {
                self.end_recording(open.id, None).await?;
            }
        } else if let Ok(live) = Arc::clone(&self.recorder.live).try_lock_owned() {
            // Nobody is writing it down.
            if recordings.open().await?.is_some_and(|still| still == open) {
                self.write_down(open.id, live).await?;
            }
        }
        Ok(())
    }
}

impl Live {
    fn new(recording: &Recording) -> Self {
        Self {
            id: recording.id,
            session: None,
            places: Vec::new(),
            samples: 0,
            pushed: recording.next_piece,
            text: Vec::new(),
            gaps: Vec::new(),
            failures: 0,
        }
    }

    fn gap(&mut self, from_ms: u64, to_ms: u64, why: GapReason) {
        // A failed piece is sent again.
        let gap = RecordingGap { from_ms, to_ms, why };
        if !self.gaps.contains(&gap) {
            self.gaps.push(gap);
        }
    }

    /// From the last finished words on, words are missing.
    fn lost_from_here(&self) -> RecordingGap {
        let at = self.time(self.samples);
        RecordingGap { from_ms: at, to_ms: at, why: GapReason::Lost }
    }

    async fn push(&mut self, app: &App, at_ms: u64, samples: &[i16]) -> Result<()> {
        match self.try_push(app, at_ms, samples).await {
            Ok(text) => {
                self.hear(text);
                self.failures = 0;
            }
            Err(error) => {
                // What the session had not finished is gone with it.
                if self.session.take().is_some() {
                    let lost = self.lost_from_here();
                    self.gap(lost.from_ms, lost.to_ms, lost.why);
                }
                self.failures += 1;
                if self.failures < TRIES {
                    return Err(error);
                }
                tracing::warn!(%error, "a piece of a recording could not become text");
                self.gap(at_ms, at_ms + to_ms(samples.len() as u64), GapReason::Lost);
                self.failures = 0;
            }
        }
        self.pushed += 1;
        Ok(())
    }

    async fn try_push(&mut self, app: &App, at_ms: u64, samples: &[i16]) -> Result<Vec<Segment>> {
        if self.session.is_none() {
            if self.pushed > 0 && self.places.is_empty() {
                // Dobby was started again: what the speech to text had not finished is gone.
                self.gap(at_ms, at_ms, GapReason::Lost);
            }
            self.session = Some(app.services.transcriber.start().await?);
            (self.places, self.samples) = (Vec::new(), 0);
        }
        let Some(session) = self.session.as_mut() else {
            return Err(Error::internal("turning a piece of a recording into text"));
        };
        session.push(samples).await?;
        let expected = self.places.last().map(|(from, ms)| ms + to_ms(self.samples - from));
        if expected.is_none_or(|expected| at_ms.abs_diff(expected) > SMALLEST_GAP_MS) {
            self.places.push((self.samples, at_ms));
        }
        self.samples += samples.len() as u64;
        session.heard().await
    }

    /// Where a sample of the session is in the recording.
    fn time(&self, sample: u64) -> u64 {
        let place = self.places.iter().rev().find(|(from, _)| *from <= sample);
        place.map_or(0, |(from, ms)| ms + to_ms(sample - from))
    }

    fn hear(&mut self, said: Vec<Segment>) {
        let samples = |ms: u64| ms.saturating_mul(u64::from(SAMPLE_RATE)) / 1000;
        for said in said {
            let (start_ms, end_ms) =
                (self.time(samples(said.start_ms)), self.time(samples(said.end_ms)));
            self.text.push(Segment { start_ms, end_ms, text: said.text });
        }
    }
}

fn to_ms(samples: u64) -> u64 {
    samples * 1000 / u64::from(SAMPLE_RATE)
}

fn is_open(recording: &Recording) -> bool {
    recording.state == RecordingState::Recording
}

fn is_overdue(recording: &Recording, now: Timestamp) -> bool {
    now.duration_since(recording.started_at) >= LONGEST
        || now.duration_since(recording.seen_at) >= LONGEST_AWAY
}

/// Ends recordings that nobody ended, and deletes old text.
pub struct Recordings;

impl Feature for Recordings {
    fn name(&self) -> &'static str {
        "recordings"
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "recordings_tidy",
            when: When::Every(Schedule::Minutes { minutes: 5 }),
            missed: MissedRun::RunOnce,
            max_attempts: 3,
            runner: Runner::Everyday,
            handler: Box::new(Tidy),
        }]
    }
}

struct Tidy;

#[async_trait]
impl JobHandler for Tidy {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        app.end_overdue_recording().await?;
        // It runs every 5 minutes, and nothing may be older.
        let before = app.now() - TEXT_KEPT + SignedDuration::from_mins(10);
        let deleted = app.services.store.recordings().forget_before(before).await?;
        if deleted > 0 {
            tracing::info!(deleted, "deleted what was said in old recordings");
        }
        Ok(())
    }
}
