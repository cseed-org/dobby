//! The course of a recording, with a fake speech to text and a fake dashboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    App,
    jobs::{JobRunner, Runner},
    meetings::recording::{Answer, LONGEST_AWAY, LONGEST_PIECE, Piece, Recordings, Stop},
};
use dobby_core::{
    ErrorKind, Result, Sensitive, ids::UserId, ports::meeting_notes::NotesProgress,
    transcription::Segment,
};
use dobby_store::recordings::{
    Begun, GapReason, NewRecording, RecordingEnd, RecordingGap, RecordingState,
};
use dobby_testkit::{TestApp, fakes::FakeMeetingNotes};
use jiff::SignedDuration;
use std::{sync::Arc, time::Duration};
use tokio::sync::Barrier;

const KIM: UserId = UserId::new(5);
const TOKEN: [u8; 32] = [1; 32];
const FIVE_SECONDS: usize = 5 * 16_000;

struct World {
    test: TestApp,
    /// As after a restart, when it is another one than the test's.
    app: Arc<App>,
}

fn new(officer: UserId, token: u8) -> NewRecording {
    NewRecording { meeting: "m1".into(), officer, token: [token; 32], form_key: "key".into() }
}

fn said(start_ms: u64, end_ms: u64, text: &str) -> Segment {
    Segment { start_ms, end_ms, text: text.into() }
}

fn piece(number: u32, at_ms: u64) -> Piece {
    Piece { number, at_ms, samples: vec![7; FIVE_SECONDS], gap: GapReason::Away }
}

impl World {
    async fn new() -> Self {
        let test = TestApp::new(&[Box::new(Recordings)]).await;
        test.meeting_notes.edit(|state| {
            for officer in [KIM, TestApp::OFFICER] {
                state
                    .meetings
                    .insert((officer, "m1".into()), FakeMeetingNotes::planned("Weekly meeting"));
            }
        });
        let app = Arc::clone(&test.app);
        Self { test, app }
    }

    async fn recording() -> Self {
        let world = Self::new().await;
        let begun = world.app.begin_recording(new(KIM, 1)).await.unwrap().unwrap();
        assert!(matches!(begun, Begun::New(_)), "{begun:?}");
        world
    }

    fn pass(&self, seconds: i64) {
        self.test.clock.advance(SignedDuration::from_secs(seconds));
    }

    /// The next five seconds, sent when they are over.
    async fn hear(&self, number: u32, at_ms: u64) -> Result<Answer> {
        self.pass(5);
        self.app.take_piece(TOKEN, piece(number, at_ms)).await
    }

    async fn stop(&self, pieces: Option<u32>, at_ms: u64) -> Result<Answer> {
        self.app.stop_recording(TOKEN, Stop { pieces, at_ms, why: GapReason::Away }).await
    }

    /// Dobby stops and is started again.
    fn restart(&mut self) {
        let registry = dobby_app::Registry::new(&[Box::new(Recordings)]).unwrap();
        self.app = Arc::new(App::new(self.app.services.clone(), registry));
    }

    fn finished(&self, text: Segment) {
        self.test.transcriber.edit(|state| state.finished.push(text));
    }

    async fn run_jobs(&self) {
        let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
        while runner.tick(&self.app).await.unwrap() {}
    }

    /// Waits for the last words.
    async fn state(&self) -> Option<RecordingState> {
        self.app.tasks.close();
        self.app.tasks.wait().await;
        self.app.tasks.reopen();
        self.app.recording_of(TOKEN).await.unwrap().map(|recording| recording.state)
    }

    async fn text(&self) -> Vec<(u64, String)> {
        let recording = self.app.recording_of(TOKEN).await.unwrap().unwrap();
        let text = self.app.services.store.recordings().text(recording.id).await.unwrap();
        text.into_iter().map(|said| (said.start_ms, Sensitive::into_exposed(said.text))).collect()
    }

    async fn gaps(&self) -> Vec<RecordingGap> {
        let recording = self.app.recording_of(TOKEN).await.unwrap().unwrap();
        self.app.services.store.recordings().gaps(recording.id).await.unwrap()
    }

    fn progress(&self) -> Vec<NotesProgress> {
        self.test.meeting_notes.edit(|state| state.progress.iter().map(|(_, now)| *now).collect())
    }

    fn samples(&self) -> usize {
        self.test.transcriber.edit(|state| state.samples_heard)
    }
}

#[tokio::test]
async fn a_recording_becomes_text_with_its_pauses() {
    let world = World::recording().await;
    assert_eq!(world.hear(0, 0).await.unwrap(), Answer::Next(1));
    world.finished(said(1_000, 2_000, "Hello."));
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
    assert_eq!(world.text().await, [(1_000, "Hello.".into())], "already while it goes on");

    // A pause of a minute. The speech to text doesn't know of it.
    world.pass(60);
    let mut third = piece(2, 70_000);
    third.gap = GapReason::Paused;
    world.pass(5);
    assert_eq!(world.app.take_piece(TOKEN, third).await.unwrap(), Answer::Next(3));
    world.test.transcriber.edit(|state| state.segments = vec![said(11_000, 12_000, "Bye.")]);

    assert_eq!(world.stop(Some(4), 0).await.unwrap(), Answer::Next(3), "one is missing");
    assert_eq!(world.stop(Some(3), 0).await.unwrap(), Answer::Ended);
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    assert_eq!(world.text().await, [(1_000, "Hello.".into()), (71_000, "Bye.".into())]);
    let gap = RecordingGap { from_ms: 10_000, to_ms: 70_000, why: GapReason::Paused };
    assert_eq!(world.gaps().await, [gap]);
    assert_eq!(world.progress(), [NotesProgress::Recording, NotesProgress::Processing]);
    assert_eq!(world.hear(3, 75_000).await.unwrap(), Answer::Ended);
}

#[tokio::test]
async fn a_piece_counts_once_and_in_order() {
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    assert_eq!(world.hear(0, 0).await.unwrap(), Answer::Next(1), "sent again");
    assert_eq!(world.hear(5, 5_000).await.unwrap(), Answer::Next(1), "too early");
    assert_eq!(world.samples(), FIVE_SECONDS);

    // It was heard but could not be counted: the browser sends it again.
    world.app.services.store.fail_writes(1);
    world.finished(said(0, 900, "Once."));
    assert!(world.hear(1, 5_000).await.is_err());
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
    assert_eq!(world.samples(), 2 * FIVE_SECONDS, "but not twice to the speech to text");
    assert_eq!(world.text().await.len(), 1);
}

#[tokio::test]
async fn a_piece_has_limits() {
    let world = World::recording().await;
    let refused = async |change: &dyn Fn(&mut Piece)| {
        let mut wrong = piece(0, 0);
        change(&mut wrong);
        world.app.take_piece(TOKEN, wrong).await.unwrap_err().kind()
    };
    assert_eq!(refused(&|piece| piece.samples.clear()).await, ErrorKind::InvalidInput);
    let too_long = refused(&|piece| piece.samples = vec![0; LONGEST_PIECE + 1]);
    assert_eq!(too_long.await, ErrorKind::InvalidInput);
    assert_eq!(refused(&|piece| piece.at_ms = 40_000).await, ErrorKind::InvalidInput, "not yet");
    assert_eq!(world.samples(), 0);
    assert_eq!(world.app.take_piece([9; 32], piece(0, 0)).await.unwrap(), Answer::Ended, "no such");
}

#[tokio::test]
async fn only_a_meeting_that_waits_for_it_is_recorded() {
    let world = World::new().await;
    let begin = |officer, token| world.app.begin_recording(new(officer, token));
    let stranger = UserId::new(8);
    assert!(begin(stranger, 1).await.unwrap().is_none(), "someone else's");
    let change = |change: &dyn Fn(&mut dobby_core::ports::meeting_notes::NotedMeeting)| {
        let mut noted = FakeMeetingNotes::planned("Weekly meeting");
        change(&mut noted);
        world.test.meeting_notes.edit(|state| state.meetings.insert((KIM, "m1".into()), noted));
    };
    change(&|noted| noted.is_done = true);
    assert!(begin(KIM, 1).await.unwrap().is_none());
    change(&|noted| noted.draft = None);
    assert!(begin(KIM, 1).await.unwrap().is_none());
    change(&|noted| noted.draft.as_mut().unwrap().is_in_person = false);
    assert!(begin(KIM, 1).await.unwrap().is_none());
    change(&|_| {});
    world.test.meeting_notes.edit(|state| state.left.insert(KIM));
    assert_eq!(begin(KIM, 1).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    world.test.meeting_notes.edit(|state| state.left.clear());

    // Without speech to text nobody talks for nothing, and the next one can start.
    world.test.transcriber.fail_next(ErrorKind::Unavailable);
    assert_eq!(begin(KIM, 1).await.unwrap_err().kind(), ErrorKind::Unavailable);
    assert!(matches!(begin(KIM, 1).await.unwrap(), Some(Begun::New(_))));
    assert!(matches!(begin(TestApp::OFFICER, 2).await.unwrap(), Some(Begun::Busy(_))));
}

#[tokio::test]
async fn the_dashboard_can_end_it_but_not_by_being_away() {
    // It doesn't answer, then the officer isn't one any more.
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.pass(60);
    world.test.meeting_notes.fail_next(ErrorKind::Unavailable);
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
    world.pass(60);
    world.test.meeting_notes.edit(|state| state.left.insert(KIM));
    assert_eq!(world.hear(2, 10_000).await.unwrap(), Answer::Ended);
    assert_eq!(world.state().await, Some(RecordingState::Heard));

    // The meeting is deleted: nothing of it stays.
    let world = World::recording().await;
    world.finished(said(0, 900, "Hello."));
    world.hear(0, 0).await.unwrap();
    world.pass(60);
    world.test.meeting_notes.edit(|state| state.meetings.clear());
    assert_eq!(world.app.recording_seen(TOKEN).await.unwrap(), Answer::Dropped);
    assert_eq!(world.state().await, None);
}

#[tokio::test]
async fn it_ends_by_itself_and_its_text_is_deleted_after_a_day() {
    let world = World::recording().await;
    world.finished(said(0, 900, "Hello."));
    world.hear(0, 0).await.unwrap();
    // During a pause the browser says that it is there.
    for _ in 0..3 {
        world.pass(10 * 60);
        assert_eq!(world.app.recording_seen(TOKEN).await.unwrap(), Answer::Next(1));
        world.run_jobs().await;
    }
    assert_eq!(world.state().await, Some(RecordingState::Recording));
    world.pass(35 * 60);
    world.run_jobs().await;
    assert_eq!(world.state().await, Some(RecordingState::Heard), "nobody was there");
    world.pass(23 * 3600);
    world.run_jobs().await;
    assert_eq!(world.text().await.len(), 1);
    world.pass(3600);
    world.run_jobs().await;
    assert_eq!(world.state().await, None);
}

#[tokio::test]
async fn three_hours_are_the_longest() {
    let world = World::recording().await;
    for minute in 0..18 {
        assert_eq!(world.app.recording_seen(TOKEN).await.unwrap(), Answer::Next(0), "{minute}");
        world.pass(600);
    }
    assert_eq!(world.app.recording_seen(TOKEN).await.unwrap(), Answer::Ended);
    // Another officer is not kept waiting for a job.
    world.state().await;
    let next = world.app.begin_recording(new(TestApp::OFFICER, 2)).await.unwrap();
    assert!(matches!(next, Some(Begun::New(_))), "{next:?}");
}

#[tokio::test]
async fn a_restart_of_dobby_costs_only_unfinished_words() {
    let mut world = World::recording().await;
    world.finished(said(0, 900, "Before."));
    world.hear(0, 0).await.unwrap();
    world.restart();

    world.finished(said(1_000, 2_000, "After."));
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
    assert_eq!(world.text().await, [(0, "Before.".into()), (6_000, "After.".into())]);
    let lost = RecordingGap { from_ms: 900, to_ms: 5_000, why: GapReason::Lost };
    assert_eq!(world.gaps().await, [lost]);
    assert_eq!(world.test.transcriber.edit(|state| state.starts), 2);

    // It stops again right after the end: the job finishes what is there.
    let id = world.app.recording_of(TOKEN).await.unwrap().unwrap().id;
    let end = RecordingEnd { at_ms: 0, why: GapReason::Away };
    world.app.services.store.recordings().stop(id, None, end, world.app.now()).await.unwrap();
    world.restart();
    // A schedule counts from the first look at it.
    world.run_jobs().await;
    world.pass(300);
    world.run_jobs().await;
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    assert_eq!(world.text().await.len(), 2);
}

#[tokio::test]
async fn a_piece_that_breaks_the_speech_to_text_is_left_out() {
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    for _ in 0..2 {
        world.test.transcriber.fail_next(ErrorKind::Internal);
        assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::NotHeard(1), "send it again");
    }
    world.test.transcriber.fail_next(ErrorKind::Internal);
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::NotHeard(2), "it is lost");
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::NotHeard(2), "also when asked again");
    world.finished(said(0, 900, "It goes on."));
    assert_eq!(world.hear(2, 10_000).await.unwrap(), Answer::Next(3));
    assert_eq!(world.text().await, [(10_000, "It goes on.".into())]);
    let gaps = world.gaps().await;
    assert!(gaps.iter().all(|gap| gap.why == GapReason::Lost), "{gaps:?}");
    assert_eq!(gaps.last().map(|gap| gap.to_ms), Some(10_000));

    // The end breaks too: what was said before stays.
    world.test.transcriber.fail_next(ErrorKind::Internal);
    world.stop(None, 0).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    assert_eq!(world.text().await.len(), 1);
}

#[tokio::test]
async fn sound_without_a_word_of_text_has_failed_and_the_tab_hears_it() {
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.test.transcriber.fail_next(ErrorKind::Internal);
    world.stop(Some(1), 0).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Failed));
    assert!(matches!(world.progress()[..], [_, _, NotesProgress::Failed(_)]));
}

fn gap(from_ms: u64, to_ms: u64, why: GapReason) -> RecordingGap {
    RecordingGap { from_ms, to_ms, why }
}

#[tokio::test]
async fn the_page_keeps_no_sound_longer_than_dobby_waits_for_it() {
    let script = include_str!("../../dobby/src/web/recorder.js");
    let pieces = script.split_once("const MOST_WAITING = ").unwrap().1.split(';').next().unwrap();
    let kept = SignedDuration::from_secs(pieces.parse::<i64>().unwrap() * 5);
    assert!(kept >= SignedDuration::from_mins(30), "the page says half an hour");
    // With time left to notice that the connection is back.
    assert!(LONGEST_AWAY >= kept + SignedDuration::from_mins(5));

    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.pass(kept.as_secs());
    world.run_jobs().await;
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
}

#[tokio::test]
async fn every_end_shows_what_is_missing_before_it() {
    let minutes = |minutes: u64| minutes * 60_000;
    // "End without the rest" throws sound away.
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.pass(20 * 60);
    world.stop(None, minutes(20)).await.unwrap();
    world.state().await;
    assert_eq!(world.gaps().await, [gap(5_000, minutes(20), GapReason::Lost)]);

    // A call took the microphone, then the officer pressed Stop.
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.pass(30 * 60);
    world.stop(Some(1), minutes(30)).await.unwrap();
    world.state().await;
    assert_eq!(world.gaps().await, [gap(5_000, minutes(30), GapReason::Away)]);

    // The phone died. And no page can say that a recording ended in the future.
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    // A schedule counts from the first look at it.
    world.run_jobs().await;
    world.pass(35 * 60);
    world.run_jobs().await;
    world.state().await;
    assert_eq!(world.gaps().await, [gap(5_000, minutes(35) + 5_000, GapReason::Away)]);
    let world = World::recording().await;
    world.pass(60);
    world.stop(Some(0), minutes(170)).await.unwrap();
    world.state().await;
    assert_eq!(world.gaps().await, [gap(0, 90_000, GapReason::Away)]);
}

#[tokio::test]
async fn sound_from_before_the_three_hours_counts_after_them() {
    const END: u64 = 3 * 3_600_000;
    let world = World::recording().await;
    for _ in 0..17 {
        world.pass(600);
        assert_eq!(world.app.recording_seen(TOKEN).await.unwrap(), Answer::Next(0));
    }
    // It waited for the connection.
    world.pass(20 * 60);
    assert_eq!(world.hear(0, END - 10_000).await.unwrap(), Answer::Next(1));
    assert_eq!(world.hear(1, END - 5_000).await.unwrap(), Answer::Next(2));
    assert_eq!(world.hear(2, END).await.unwrap(), Answer::Ended, "but none from after them");
    world.state().await;
    assert_eq!(world.gaps().await, [gap(0, END - 10_000, GapReason::Away)]);
}

#[tokio::test]
async fn a_start_goes_on_when_the_browser_hangs_up() {
    let world = World::new().await;
    let hold = Arc::new(Barrier::new(2));
    world.test.transcriber.edit(|state| state.hold_next_start = Some(hold.clone()));
    let first = tokio::spawn({
        let app = Arc::clone(&world.app);
        async move { app.begin_recording(new(KIM, 9)).await }
    });
    hold.wait().await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    // They press again, while the speech to text still gets ready.
    let app = Arc::clone(&world.app);
    let again = tokio::spawn(async move { app.begin_recording(new(KIM, 1)).await });
    world.pass(45);
    hold.wait().await;
    let again = again.await.unwrap().unwrap();
    let Some(Begun::Again(recording)) = again else { panic!("{again:?}") };
    assert_eq!(recording.started_at, world.app.now(), "it begins when Dobby hears");
    assert_eq!(world.test.transcriber.edit(|state| state.starts), 1);
    assert_eq!(world.progress(), [NotesProgress::Recording]);
    assert_eq!(world.hear(0, 0).await.unwrap(), Answer::Next(1));
}

#[tokio::test]
async fn going_on_makes_sure_that_dobby_hears() {
    let mut world = World::recording().await;
    world.finished(said(0, 900, "Before."));
    world.hear(0, 0).await.unwrap();
    world.restart();
    world.test.transcriber.fail_next(ErrorKind::Unavailable);
    let refused = world.app.begin_recording(new(KIM, 1)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Unavailable);
    assert_eq!(world.state().await, Some(RecordingState::Recording), "what was said is kept");
    let again = world.app.begin_recording(new(KIM, 1)).await.unwrap();
    assert!(matches!(again, Some(Begun::Again(_))), "{again:?}");
    assert_eq!(world.test.transcriber.edit(|state| state.starts), 2);
}

#[tokio::test]
async fn speech_to_text_that_hangs_blocks_nobody() {
    // No start answers: nothing stays open.
    let world = World::new().await;
    tokio::time::pause();
    world.test.transcriber.edit(|state| state.hangs = Some("start"));
    let refused = world.app.begin_recording(new(KIM, 1)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Timeout);
    assert!(world.app.services.store.recordings().open().await.unwrap().is_none());

    // A piece fails, and later ones too, but the end comes.
    world.test.transcriber.edit(|state| state.hangs = None);
    world.app.begin_recording(new(KIM, 1)).await.unwrap();
    for call in ["push", "heard"] {
        world.test.transcriber.edit(|state| state.hangs = Some(call));
        assert_eq!(world.hear(0, 0).await.unwrap(), Answer::NotHeard(0), "{call}");
    }
    world.test.transcriber.edit(|state| state.hangs = Some("finish"));
    assert_eq!(world.hear(0, 0).await.unwrap(), Answer::Next(1));
    world.stop(Some(1), 5_000).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Failed));
}

#[tokio::test]
async fn old_text_is_deleted_before_the_job_waits_for_an_open_recording() {
    let world = World::recording().await;
    world.finished(said(0, 900, "Old."));
    world.hear(0, 0).await.unwrap();
    world.stop(Some(1), 5_000).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    world.run_jobs().await;
    world.pass(24 * 3600);
    // The job has to end the next one, and can't while the speech to text has a piece of it.
    world.app.begin_recording(new(TestApp::OFFICER, 2)).await.unwrap();
    let hold = Arc::new(Barrier::new(2));
    world.test.transcriber.edit(|state| state.hold_next_push = Some(hold.clone()));
    let app = Arc::clone(&world.app);
    let taking = tokio::spawn(async move { app.take_piece([2; 32], piece(0, 0)).await });
    hold.wait().await;
    world.pass(35 * 60);
    let deleted = async {
        while world.app.recording_of(TOKEN).await.unwrap().is_some() {
            tokio::task::yield_now().await;
        }
        assert!(!taking.is_finished());
        hold.wait().await;
    };
    let both = async { tokio::join!(world.run_jobs(), deleted) };
    // Less than what a piece may take.
    let done = tokio::time::timeout(Duration::from_secs(10), both).await;
    assert!(done.is_ok(), "the text is still there");
    taking.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_crash_loses_everything_since_the_last_words_and_says_so() {
    // The speech to text says nothing before the end, and breaks after half a minute.
    let world = World::recording().await;
    for number in 0..6 {
        world.hear(number, u64::from(number) * 5_000).await.unwrap();
    }
    world.test.transcriber.fail_next(ErrorKind::Internal);
    assert_eq!(world.hear(6, 30_000).await.unwrap(), Answer::NotHeard(6));
    assert_eq!(world.hear(6, 30_000).await.unwrap(), Answer::Next(7));
    assert_eq!(world.gaps().await, [gap(0, 30_000, GapReason::Lost)]);

    // Two gaps that could not be stored yet, and an end that fails: none of them is forgotten.
    let world = World::recording().await;
    world.finished(said(0, 5_000, "Hello."));
    world.hear(0, 0).await.unwrap();
    world.pass(60);
    let paused = Piece { gap: GapReason::Paused, ..piece(1, 60_000) };
    world.app.services.store.fail_writes(1);
    assert!(world.app.take_piece(TOKEN, paused).await.is_err());
    world.test.transcriber.fail_next(ErrorKind::Internal);
    world.stop(Some(1), 65_000).await.unwrap();
    world.state().await;
    let gaps = world.gaps().await;
    assert!(gaps.contains(&gap(5_000, 60_000, GapReason::Paused)), "{gaps:?}");
    assert!(gaps.iter().any(|gap| gap.why == GapReason::Lost), "{gaps:?}");
}

/// The speech to text started again by itself, and lost the end of what was said before a pause.
#[tokio::test]
async fn what_the_speech_to_text_lost_is_a_gap_at_its_place() {
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.pass(60);
    world.finished(said(0, 3_000, "Before."));
    world.finished(said(6_000, 7_000, "After."));
    world.test.transcriber.edit(|state| state.lost = Some((3_000, 5_000)));
    let paused = Piece { gap: GapReason::Paused, ..piece(1, 60_000) };
    assert_eq!(world.app.take_piece(TOKEN, paused).await.unwrap(), Answer::Next(2));
    assert_eq!(world.text().await, [(0, "Before.".into()), (61_000, "After.".into())]);
    let gaps = world.gaps().await;
    assert_eq!(gaps.len(), 2, "{gaps:?}");
    assert!(gaps.contains(&gap(3_000, 5_000, GapReason::Lost)), "{gaps:?}");
    assert!(gaps.contains(&gap(5_000, 60_000, GapReason::Paused)), "{gaps:?}");
    assert_eq!(world.test.transcriber.edit(|state| state.starts), 1);
}

#[tokio::test]
async fn what_was_finished_before_a_failure_is_kept() {
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.finished(said(0, 3_000, "Just in time."));
    world.test.transcriber.fail_next(ErrorKind::Internal);
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::NotHeard(1));
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
    assert_eq!(world.text().await, [(0, "Just in time.".into())]);
    assert_eq!(world.gaps().await, [gap(3_000, 5_000, GapReason::Lost)]);
}

#[tokio::test]
async fn a_deleted_meeting_is_noticed_while_its_tab_is_closed() {
    let world = World::recording().await;
    world.finished(said(0, 900, "Hello."));
    world.hear(0, 0).await.unwrap();
    world.run_jobs().await;
    world.test.meeting_notes.edit(|state| state.meetings.clear());
    world.pass(300);
    world.run_jobs().await;
    assert_eq!(world.state().await, None);
}

#[tokio::test]
async fn no_sound_stays_in_memory_when_its_recording_is_deleted_meanwhile() {
    let world = World::recording().await;
    let open = || world.test.transcriber.edit(|state| state.open);
    world.hear(0, 0).await.unwrap();
    assert_eq!(open(), 1);
    let hold = Arc::new(Barrier::new(2));
    world.test.transcriber.edit(|state| state.hold_next_push = Some(hold.clone()));
    world.pass(5);
    let app = Arc::clone(&world.app);
    let taking = tokio::spawn(async move { app.take_piece(TOKEN, piece(1, 5_000)).await });
    hold.wait().await;
    let id = world.app.recording_of(TOKEN).await.unwrap().unwrap().id;
    world.app.services.store.recordings().discard(id, world.app.now()).await.unwrap();
    hold.wait().await;
    assert_eq!(taking.await.unwrap().unwrap(), Answer::Ended);
    assert_eq!(open(), 0);
}
