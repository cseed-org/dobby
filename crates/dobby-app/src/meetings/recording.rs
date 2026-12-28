//! The course of a recording: who may start it, its sound in numbered pieces, and its end.
//!
//! - The sound goes from the request straight to the speech to text and is never stored. What was said
//!   is in the database until the notes are made, at most [`NOTES_WAIT`].
//! - Pieces count once and in order. The browser keeps each one until Dobby has confirmed it.
//! - The club has one recording at a time: a small computer can't turn two into text.

pub use super::filing::FileNotes;
use super::{filing, work::say_state};
use crate::{
    App, Feature,
    jobs::{JobHandler, JobSpec, Runner, When},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{RecordingId, UserId},
    ports::{
        dashboard::{MeetingNote, NoteAnswer, NoteDraft, NoteKind, Recording as Stage},
        transcriber::TranscriptionSession,
    },
    schedule::{MissedRun, Schedule},
    transcription::{self, Passage, SAMPLE_RATE, Segment},
};
use dobby_store::{
    ClaimedJob,
    recordings::{
        Begun, GapReason, NewRecording, Progress, Recording, RecordingEnd, RecordingGap,
        RecordingState, RecordingToken, SMALLEST_GAP_MS,
    },
};
use jiff::{SignedDuration, Timestamp};
use std::{
    sync::{Arc, PoisonError},
    time::Duration,
};
use tokio::sync::{Mutex, OwnedMutexGuard};

pub const LONGEST: SignedDuration = SignedDuration::from_hours(3);
const LONGEST_MS: u64 = 3 * 3600 * 1000;
/// How long a browser may be away before the recording ends by itself. Longer than the half hour of sound that
/// `recorder.js` keeps without a connection: all of that still counts when the browser is back.
pub const LONGEST_AWAY: SignedDuration = SignedDuration::from_mins(35);
/// How long after its end a recording waits for its notes. Then its text is deleted, whatever keeps them. A job
/// does that every 5 minutes, so that nothing is ever older than a day.
pub const NOTES_WAIT: SignedDuration = SignedDuration::from_mins(24 * 60 - 10);
/// Then the dashboard has been told, or never will be.
const LONGEST_KNOWN: SignedDuration = SignedDuration::from_hours(73);
/// 10 seconds: twice what the recorder sends.
pub const LONGEST_PIECE: usize = 10 * SAMPLE_RATE as usize;

/// How often the dashboard is asked whether the officer may still record.
const ASK_AGAIN: SignedDuration = SignedDuration::from_mins(1);
/// Sound can't come from the future, but the two clocks are not exactly the same.
const CLOCKS_APART_MS: u64 = 30_000;
/// The speech to text hangs if it takes longer than these. Without them, it would block every recording, and the
/// jobs that wait for one. Loading its model is the slow part of a start; less than the 100 seconds after
/// which Cloudflare gives up.
pub(super) const LONGEST_START: Duration = Duration::from_secs(80);
/// The speech to text starts again by itself when it breaks off, and has its own, shorter limits for that. This
/// one is only for when they fail too.
pub(super) const LONGEST_HEARING: Duration = Duration::from_secs(70);
/// More sound than this without text waits for the speech to text: at most 30 seconds are speech that goes on, and
/// 5 a piece that just came.
const SURELY_WAITS_MS: u64 = 35_000;
/// If sound waits this long without any new text, the speech to text hangs. At worst it writes for 30 seconds.
const LONGEST_STILL: SignedDuration = SignedDuration::from_secs(35);
/// Between two pieces, while the page has a connection.
const LONGEST_BETWEEN: SignedDuration = SignedDuration::from_secs(5);
/// The rest can be all of three hours.
const LONGEST_FINISH: Duration = Duration::from_mins(30);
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
    /// Up to here, everything is text or a gap.
    done_ms: u64,
    /// The pieces before this one are with the speech to text, also if that could not be stored.
    pushed: u32,
    /// Not stored yet.
    text: Vec<Segment>,
    gaps: Vec<RecordingGap>,
    failures: u8,
    hearing: Hearing,
    /// How far the session was when it was last asked, counted in its own sound.
    session_done_ms: u64,
    /// How long sound has waited for the speech to text without any new text. `None` when none waits.
    still: Option<SignedDuration>,
    asked_at: Timestamp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hearing {
    Fine,
    /// Much sound waits, for example after a lost connection, and becomes text.
    CatchingUp,
    /// Sound was lost or no text comes, and none has come since.
    Deaf,
}

/// What became of a piece.
enum Pushed {
    Taken,
    /// The speech to text failed: the browser should send it again.
    Failed,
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
    /// The same, but the speech to text fails or hangs: sound can be lost until it works again.
    NotHeard(u32),
    /// The same, and the text is behind. It takes longer, and nothing is lost by that.
    CatchingUp(u32),
    /// Nothing more is taken.
    Ended,
    /// The dashboard doesn't wait for its notes any more: nothing of it is kept.
    Dropped,
}

/// How the officer ends a recording.
pub struct Stop {
    /// How many pieces the browser sent. `None` ends it without those that are missing.
    pub pieces: Option<u32>,
    /// Where it ended, in milliseconds from the start.
    pub at_ms: u64,
    /// Why there is no sound between the last piece and there.
    pub why: GapReason,
}

impl App {
    /// Starts or goes on. The caller has checked that the officer confirmed everyone's consent. `None` if
    /// there is nothing for this officer to record. It ends what it began even if the browser hangs up, so
    /// that nothing is left half started.
    pub async fn begin_recording(&self, new: NewRecording) -> Result<Option<Begun>> {
        let app = self.clone();
        let beginning = self.tasks.spawn(async move { app.begin(new).await });
        beginning.await.map_err(|_| Error::internal("starting a recording"))?
    }

    async fn begin(&self, new: NewRecording) -> Result<Option<Begun>> {
        if self.to_record(new.officer, &new.meeting).await?.is_none() {
            return Ok(None);
        }
        // One that nobody looked after any more must not be in the way.
        self.end_overdue_recording().await?;
        let recordings = self.services.store.recordings();
        let is_theirs = |open: &Recording| {
            is_open(open) && open.officer == new.officer && open.meeting == new.meeting
        };
        if let Some(open) = recordings.open().await?.filter(|open| !is_theirs(open)) {
            return Ok(Some(Begun::Busy(open)));
        }
        // Another request of theirs may be starting it: then this waits until it hears.
        let mut live = self.recorder.live.lock().await;
        let begun = recordings.begin(new, self.now()).await?;
        let (recording, is_new) = match &begun {
            Begun::New(recording) => (recording, true),
            Begun::Again(recording) => (recording, false),
            Begun::Busy(_) => return Ok(Some(begun)),
        };
        // The model takes a while to load. Without it, everyone would talk for nothing.
        if let Err(error) = self.get_ready(&mut live, recording).await {
            if is_new {
                *live = None;
                recordings.discard(recording.id, self.now()).await?;
            }
            return Err(error);
        }
        if !is_new {
            return Ok(Some(begun));
        }
        let recording = recordings.ready(recording.id, self.now()).await?;
        self.tell_progress(&recording, Stage::Recording).await;
        Ok(Some(Begun::New(recording)))
    }

    async fn get_ready(&self, live: &mut Option<Live>, recording: &Recording) -> Result<()> {
        let live = self.take_up(live, recording).await?;
        if live.session.is_none() { live.start(self).await } else { Ok(()) }
    }

    /// What is in memory of this recording. After a restart nothing is: what was not text by then is lost.
    async fn take_up<'a>(
        &self,
        live: &'a mut Option<Live>,
        recording: &Recording,
    ) -> Result<&'a mut Live> {
        if live.as_ref().is_none_or(|live| live.id != recording.id) {
            let done_ms = self.services.store.recordings().heard_until(recording.id).await?;
            let mut new = Live::new(recording, done_ms, self.now());
            new.lose_until(recording.heard_ms);
            *live = Some(new);
        }
        live.as_mut().ok_or_else(|| Error::internal("taking up a recording"))
    }

    /// The meeting with its draft, if it is this officer's and waits to be recorded in person.
    pub async fn to_record(&self, officer: UserId, meeting: &str) -> Result<Option<MeetingNote>> {
        let waits = |note: &MeetingNote| {
            let is_in_person = |draft: &NoteDraft| draft.kind == NoteKind::InPerson;
            note.recording != Some(Stage::Done) && note.draft.as_ref().is_some_and(is_in_person)
        };
        Ok(match self.services.dashboard.meeting_note(officer, meeting).await? {
            NoteAnswer::Now(note) => Some(*note).filter(waits),
            NoteAnswer::Over(_) => None,
        })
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
        if let Err(ended) = self.recording_goes_on(token).await? {
            return Ok(ended);
        }
        let mut live = self.recorder.live.lock().await;
        // Another piece may have come, or the end, while this one waited.
        let recordings = self.services.store.recordings();
        let Some(recording) = recordings.of(token).await?.filter(is_open) else {
            return Ok(Answer::Ended);
        };
        if piece.number != recording.next_piece {
            return Ok(next(live.as_ref(), recording.next_piece));
        }
        let wrong = || Error::new(ErrorKind::InvalidInput, context);
        if piece.samples.is_empty() || piece.samples.len() > LONGEST_PIECE {
            return Err(wrong());
        }
        let at_ms = piece.at_ms.max(recording.heard_ms);
        let end_ms = at_ms + to_ms(piece.samples.len() as u64);
        if end_ms > elapsed_ms(&recording, self.now()) + CLOCKS_APART_MS {
            return Err(wrong());
        }
        if piece.at_ms >= LONGEST_MS {
            drop(live);
            self.end_by_itself(&recording).await?;
            return Ok(Answer::Ended);
        }
        let heard = self.take_up(&mut live, &recording).await?;
        if heard.pushed == piece.number {
            if at_ms > recording.heard_ms + SMALLEST_GAP_MS {
                heard.gap(recording.heard_ms, at_ms, piece.gap);
            }
            if let Pushed::Failed = heard.push(self, at_ms, &piece.samples).await {
                // The browser is there, whatever happens to its sound.
                recordings.seen(recording.id, self.now()).await?;
                return Ok(Answer::NotHeard(piece.number));
            }
        }
        let progress = Progress {
            piece: piece.number,
            heard_ms: end_ms,
            gaps: heard.gaps.clone(),
            text: heard.text.clone(),
        };
        if !recordings.took(recording.id, progress, self.now()).await? {
            // It is gone, so its sound goes too.
            *live = None;
            return Ok(Answer::Ended);
        }
        heard.text.clear();
        heard.gaps.clear();
        Ok(next(Some(heard), piece.number + 1))
    }

    /// The browser is still there, for example during a pause.
    pub async fn recording_seen(&self, token: RecordingToken) -> Result<Answer> {
        let recording = match self.recording_goes_on(token).await? {
            Ok(recording) => recording,
            Err(ended) => return Ok(ended),
        };
        // The page says this only when no sound waits.
        if elapsed_ms(&recording, self.now()) >= LONGEST_MS {
            self.end_by_itself(&recording).await?;
            return Ok(Answer::Ended);
        }
        self.services.store.recordings().seen(recording.id, self.now()).await?;
        // A piece on its way brings news itself.
        let Ok(mut live) = self.recorder.live.try_lock() else {
            return Ok(Answer::Next(recording.next_piece));
        };
        let mut live = live.as_mut().filter(|live| live.id == recording.id);
        if let Some(live) = &mut live {
            live.look(self.now()).await;
        }
        Ok(next(live.as_deref(), recording.next_piece))
    }

    /// Ends the officer's recording once all their pieces are here, or without them.
    pub async fn stop_recording(&self, token: RecordingToken, stop: Stop) -> Result<Answer> {
        let Some(recording) = self.recording_of(token).await?.filter(is_open) else {
            return Ok(Answer::Ended);
        };
        if stop.pieces.is_some_and(|pieces| pieces > recording.next_piece) {
            return Ok(Answer::Next(recording.next_piece));
        }
        let latest = elapsed_ms(&recording, self.now()) + CLOCKS_APART_MS;
        let why = if stop.pieces.is_some() { stop.why } else { GapReason::Lost };
        let at_ms = stop.at_ms.min(latest).min(LONGEST_MS);
        // Not when Dobby hears of it: the page may have tried for hours to say so.
        let length = i64::try_from(at_ms.max(recording.heard_ms)).unwrap_or(i64::MAX);
        let ended_at = recording.started_at + SignedDuration::from_millis(length).min(LONGEST);
        let end = RecordingEnd { ended_at: ended_at.min(self.now()), at_ms, why };
        self.end_recording(recording.id, Some(recording.officer), end).await?;
        Ok(Answer::Ended)
    }

    /// The open recording of this cookie, or what to answer because it has ended.
    async fn recording_goes_on(
        &self,
        token: RecordingToken,
    ) -> Result<std::result::Result<Recording, Answer>> {
        let Some(recording) = self.recording_of(token).await?.filter(is_open) else {
            return Ok(Err(Answer::Ended));
        };
        Ok(match self.end_if_due(&recording).await? {
            Some(ended) => Err(ended),
            None => Ok(recording),
        })
    }

    /// Ends an open recording if it is too long, nobody is there any more, or the dashboard says so.
    async fn end_if_due(&self, recording: &Recording) -> Result<Option<Answer>> {
        if is_overdue(recording, self.now()) {
            self.end_by_itself(recording).await?;
            return Ok(Some(Answer::Ended));
        }
        Ok(match self.wanted(recording).await {
            Wanted::Yes => None,
            Wanted::NoMore => {
                self.end_by_itself(recording).await?;
                Some(Answer::Ended)
            }
            Wanted::Gone => {
                self.drop_recording(recording.id).await?;
                Some(Answer::Dropped)
            }
        })
    }

    /// Nobody said where it ended, so it ended when the browser was last there, however late Dobby notices. The
    /// meeting may have gone on, so everything after the last piece is missing.
    async fn end_by_itself(&self, recording: &Recording) -> Result<()> {
        let ended_at = recording.seen_at.min(recording.started_at + LONGEST);
        let at_ms = elapsed_ms(recording, self.now()).min(LONGEST_MS);
        let end = RecordingEnd { ended_at, at_ms, why: GapReason::Away };
        self.end_recording(recording.id, None, end).await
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
        match self.to_record(recording.officer, &recording.meeting).await {
            Ok(Some(_)) => Wanted::Yes,
            Ok(None) => Wanted::Gone,
            Err(error) if error.kind() == ErrorKind::NotAllowed => Wanted::NoMore,
            Err(error) => {
                tracing::warn!(%error, "the dashboard could not confirm a recording");
                Wanted::Yes
            }
        }
    }

    /// The tab shows it. The recording doesn't depend on that.
    async fn tell_progress(&self, recording: &Recording, stage: Stage) {
        let said = say_state(self, recording.officer, &recording.meeting, stage, None).await;
        if let Err(error) = said {
            tracing::warn!(%error, "the dashboard could not be told how far a recording is");
        }
    }

    /// The meeting was deleted, or its notes don't wait for Dobby any more: nothing of it is kept.
    async fn drop_recording(&self, id: RecordingId) -> Result<()> {
        // Also ends the speech to text, with what it heard. No piece may come before it is deleted.
        let mut live = self.recorder.live.lock().await;
        *live = None;
        self.services.store.recordings().discard(id, self.now()).await
    }

    /// Takes no more sound. The rest becomes text in the background.
    async fn end_recording(
        &self,
        id: RecordingId,
        by: Option<UserId>,
        end: RecordingEnd,
    ) -> Result<()> {
        // A piece that is being taken still counts.
        let live = Arc::clone(&self.recorder.live).lock_owned().await;
        if self.services.store.recordings().stop(id, by, end, self.now()).await? {
            self.write_down_later(id, live);
        }
        Ok(())
    }

    /// In the background, because it can take long.
    fn write_down_later(&self, id: RecordingId, live: OwnedMutexGuard<Option<Live>>) {
        let app = self.clone();
        self.tasks.spawn(async move {
            if let Err(error) = app.write_down(id, live).await {
                // The job tries again.
                tracing::warn!(%error, "a recording's text could not be finished");
            }
        });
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
        self.tell_progress(&recording, Stage::Processing).await;
        self.take_up(&mut live, &recording).await?;
        let Some(mut live) = live.take() else { return Ok(()) };
        if let Some(session) = live.session.take() {
            match within(LONGEST_FINISH, session.finish()).await {
                Ok(rest) => live.hear(rest),
                Err(error) => {
                    tracing::warn!(%error, "the end of a recording could not become text");
                    live.lose_until(live.time(live.samples));
                }
            }
        }
        recordings.finish(id, live.text, live.gaps).await?;
        // Without it, the hourly job finds it.
        if let Err(error) = filing::plan(self, self.now()).await {
            tracing::warn!(%error, "a recording's notes have to wait for an hour");
        }
        Ok(())
    }

    /// Looks after the open recording: nobody else may be there to end it, or a restart interrupted its end.
    async fn end_overdue_recording(&self) -> Result<()> {
        let recordings = self.services.store.recordings();
        let Some(open) = recordings.open().await? else { return Ok(()) };
        if open.state == RecordingState::Recording {
            self.end_if_due(&open).await?;
        } else if let Ok(live) = Arc::clone(&self.recorder.live).try_lock_owned() {
            // Nobody is writing it down.
            if recordings.open().await?.is_some_and(|still| still == open) {
                self.write_down_later(open.id, live);
            }
        }
        Ok(())
    }
}

impl Live {
    fn new(recording: &Recording, done_ms: u64, now: Timestamp) -> Self {
        Self {
            id: recording.id,
            session: None,
            places: Vec::new(),
            samples: 0,
            done_ms,
            pushed: recording.next_piece,
            text: Vec::new(),
            gaps: Vec::new(),
            failures: 0,
            hearing: Hearing::Fine,
            session_done_ms: 0,
            still: None,
            asked_at: now,
        }
    }

    fn gap(&mut self, from_ms: u64, to_ms: u64, why: GapReason) {
        // A failed piece is sent again.
        let gap = RecordingGap { from_ms, to_ms, why };
        if !self.gaps.contains(&gap) {
            self.gaps.push(gap);
        }
    }

    /// What the speech to text had not finished is gone, up to there.
    fn lose_until(&mut self, to_ms: u64) {
        if to_ms > self.done_ms {
            self.gap(self.done_ms, to_ms, GapReason::Lost);
            self.done_ms = to_ms;
        }
    }

    async fn start(&mut self, app: &App) -> Result<()> {
        self.session = Some(within(LONGEST_START, app.services.transcriber.start()).await?);
        (self.places, self.samples) = (Vec::new(), 0);
        (self.session_done_ms, self.still) = (0, None);
        Ok(())
    }

    async fn push(&mut self, app: &App, at_ms: u64, samples: &[i16]) -> Pushed {
        match self.try_push(app, at_ms, samples).await {
            Ok(news) => {
                self.failures = 0;
                self.learn(news, app.now());
            }
            Err(error) => {
                tracing::warn!(%error, "a piece of a recording could not become text");
                self.hearing = Hearing::Deaf;
                if let Some(mut session) = self.session.take() {
                    // What it had finished before, and what it knows to be lost.
                    if let Ok(last) = within(LONGEST_HEARING, session.heard()).await {
                        self.hear(last.passages);
                    }
                    // This piece is sent again.
                    self.lose_until(self.time(self.samples).min(at_ms));
                }
                self.failures += 1;
                if self.failures < TRIES {
                    return Pushed::Failed;
                }
                let end_ms = at_ms + to_ms(samples.len() as u64);
                self.gap(at_ms, end_ms, GapReason::Lost);
                self.done_ms = end_ms;
                self.failures = 0;
            }
        }
        self.pushed += 1;
        Pushed::Taken
    }

    async fn try_push(
        &mut self,
        app: &App,
        at_ms: u64,
        samples: &[i16],
    ) -> Result<transcription::Progress> {
        if self.session.is_none() {
            self.start(app).await?;
        }
        let Some(session) = self.session.as_mut() else {
            return Err(Error::internal("turning a piece of a recording into text"));
        };
        within(LONGEST_HEARING, session.push(samples)).await?;
        let expected = self.places.last().map(|(from, ms)| ms + to_ms(self.samples - from));
        if expected.is_none_or(|expected| at_ms.abs_diff(expected) > SMALLEST_GAP_MS) {
            self.places.push((self.samples, at_ms));
        }
        self.samples += samples.len() as u64;
        within(LONGEST_HEARING, session.heard()).await
    }

    /// What is new while no sound comes. If the session has ended, the next piece finds out.
    async fn look(&mut self, now: Timestamp) {
        let Some(session) = self.session.as_mut() else { return };
        if let Ok(news) = within(LONGEST_HEARING, session.heard()).await {
            self.learn(news, now);
        }
    }

    fn learn(&mut self, news: transcription::Progress, now: Timestamp) {
        // Without a connection nobody asked, and there was nothing to do.
        let passed = now.duration_since(self.asked_at).min(LONGEST_BETWEEN);
        self.asked_at = now;
        let has_moved = news.done_ms > self.session_done_ms;
        self.session_done_ms = news.done_ms;
        let waits = news.heard_ms.saturating_sub(news.done_ms) > SURELY_WAITS_MS;
        self.still = waits.then(|| match self.still {
            Some(still) if !has_moved => still + passed,
            _ => SignedDuration::ZERO,
        });
        let hangs = news.is_behind() && self.still.is_some_and(|still| still >= LONGEST_STILL);
        let is_lost = |passage: &Passage| matches!(passage, Passage::Gap { .. });
        let is_still_deaf = self.hearing == Hearing::Deaf && !has_moved;
        self.hearing = if hangs || is_still_deaf || news.passages.iter().any(is_lost) {
            Hearing::Deaf
        } else if news.is_behind() {
            Hearing::CatchingUp
        } else {
            Hearing::Fine
        };
        self.hear(news.passages);
    }

    /// Where a sample of the session is in the recording.
    fn time(&self, sample: u64) -> u64 {
        let place = self.places.iter().rev().find(|(from, _)| *from <= sample);
        place.map_or(0, |(from, ms)| ms + to_ms(sample - from))
    }

    /// The same for the end of something. If the recorder paused right there, that is before the pause.
    fn end_time(&self, sample: u64) -> u64 {
        let place = self.places.iter().rev().find(|(from, _)| *from < sample);
        place.map_or_else(|| self.time(sample), |(from, ms)| ms + to_ms(sample - from))
    }

    fn hear(&mut self, passages: Vec<Passage>) {
        let samples = |ms: u64| ms.saturating_mul(u64::from(SAMPLE_RATE)) / 1000;
        for passage in passages {
            let end_ms = match passage {
                Passage::Speech(said) => {
                    let start_ms = self.time(samples(said.start_ms));
                    let end_ms = self.end_time(samples(said.end_ms));
                    self.text.push(Segment { start_ms, end_ms, text: said.text });
                    end_ms
                }
                Passage::Gap { start_ms, end_ms } => {
                    let end_ms = self.end_time(samples(end_ms));
                    self.gap(self.time(samples(start_ms)), end_ms, GapReason::Lost);
                    end_ms
                }
            };
            self.done_ms = self.done_ms.max(end_ms);
        }
    }
}

fn next(live: Option<&Live>, piece: u32) -> Answer {
    match live.map(|live| live.hearing) {
        Some(Hearing::Deaf) => Answer::NotHeard(piece),
        Some(Hearing::CatchingUp) => Answer::CatchingUp(piece),
        Some(Hearing::Fine) | None => Answer::Next(piece),
    }
}

fn to_ms(samples: u64) -> u64 {
    samples * 1000 / u64::from(SAMPLE_RATE)
}

/// Fails when the speech to text takes too long.
async fn within<T>(longest: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    let done = tokio::time::timeout(longest, work).await;
    done.unwrap_or_else(|_| Err(Error::new(ErrorKind::Timeout, "waiting for the speech to text")))
}

/// Since the recording began.
pub fn elapsed_ms(recording: &Recording, now: Timestamp) -> u64 {
    u64::try_from(now.duration_since(recording.started_at).as_millis()).unwrap_or(0)
}

fn is_open(recording: &Recording) -> bool {
    recording.state == RecordingState::Recording
}

fn is_overdue(recording: &Recording, now: Timestamp) -> bool {
    // Sound from before the end of the three hours can still be on its way.
    now.duration_since(recording.started_at) >= LONGEST + LONGEST_AWAY
        || now.duration_since(recording.seen_at) >= LONGEST_AWAY
}

/// Ends recordings that nobody ended, and deletes old text.
pub struct Recordings;

impl Feature for Recordings {
    fn name(&self) -> &'static str {
        "recordings"
    }

    fn jobs(&self) -> Vec<JobSpec> {
        jobs(&FileNotes::default())
    }
}

/// The jobs of [`Recordings`], with what makes the notes.
pub fn jobs(filer: &FileNotes) -> Vec<JobSpec> {
    let every = |minutes| When::Every(Schedule::Minutes { minutes });
    let tidy = JobSpec {
        name: "recordings_tidy",
        when: every(5),
        missed: MissedRun::RunOnce,
        max_attempts: 3,
        runner: Runner::Everyday,
        handler: Box::new(Tidy),
    };
    let file = |name, when| JobSpec {
        name,
        when,
        missed: MissedRun::RunOnce,
        // What failed is tried again by the next run.
        max_attempts: 1,
        runner: Runner::Model,
        handler: Box::new(filer.clone()),
    };
    vec![tidy, file(filing::JOB, When::OnDemand), file(filing::HOURLY, every(60))]
}

struct Tidy;

#[async_trait]
impl JobHandler for Tidy {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let recordings = app.services.store.recordings();
        if recordings.give_up_before(app.now() - NOTES_WAIT).await? > 0 {
            tracing::warn!("deleted what was said in old recordings without notes");
            filing::plan(app, app.now()).await?;
        }
        recordings.forget_before(app.now() - LONGEST_KNOWN).await?;
        // After that, because this can wait for others.
        app.end_overdue_recording().await
    }
}
