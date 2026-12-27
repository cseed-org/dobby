//! The course of a recording, with a fake speech to text and a fake dashboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    App,
    jobs::{JobRunner, Runner},
    meetings::recording::{Answer, LONGEST_PIECE, Piece, Recordings},
};
use dobby_core::{
    ErrorKind, Result, Sensitive, ids::UserId, ports::meeting_notes::NotesProgress,
    transcription::Segment,
};
use dobby_store::recordings::{Begun, GapReason, NewRecording, RecordingGap, RecordingState};
use dobby_testkit::{TestApp, fakes::FakeMeetingNotes};
use jiff::SignedDuration;
use std::{sync::Arc, time::Duration};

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

    assert_eq!(
        world.app.stop_recording(TOKEN, Some(4)).await.unwrap(),
        Answer::Next(3),
        "one is missing"
    );
    assert_eq!(world.app.stop_recording(TOKEN, Some(3)).await.unwrap(), Answer::Ended);
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    assert_eq!(world.text().await, [(1_000, "Hello.".into()), (71_000, "Bye.".into())]);
    let gap = RecordingGap { from_ms: 10_000, to_ms: 70_000, why: GapReason::Paused };
    assert_eq!(world.gaps().await, [gap]);
    assert_eq!(world.progress(), [NotesProgress::Recording, NotesProgress::Processing]);
    assert_eq!(world.hear(3, 75_000).await.unwrap(), Answer::Ended);
}

#[tokio::test]
async fn getting_ready_is_no_gap_but_a_tab_closed_at_once_is() {
    for (started_after, gaps) in [(20, 0), (300, 1)] {
        let world = World::recording().await;
        world.pass(started_after);
        world.hear(0, u64::try_from(started_after).unwrap() * 1_000).await.unwrap();
        assert_eq!(world.gaps().await.len(), gaps, "{started_after}");
    }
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
    assert_eq!(world.app.recording_seen(TOKEN).await.unwrap(), Answer::Ended);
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
    world.pass(15 * 60);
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
    let (services, registry) = (world.app.services.clone(), Arc::clone(&world.app.registry));
    let mut restarted = App::new(services, dobby_app::Registry::new(&[]).unwrap());
    restarted.registry = registry;
    world.app = Arc::new(restarted);

    world.finished(said(1_000, 2_000, "After."));
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
    assert_eq!(world.text().await, [(0, "Before.".into()), (6_000, "After.".into())]);
    let lost = RecordingGap { from_ms: 5_000, to_ms: 5_000, why: GapReason::Lost };
    assert_eq!(world.gaps().await, [lost]);
    assert_eq!(world.test.transcriber.edit(|state| state.starts), 2);

    // It stops again right after the end: the job finishes what is there.
    let id = world.app.recording_of(TOKEN).await.unwrap().unwrap().id;
    world.app.services.store.recordings().stop(id, None, world.app.now()).await.unwrap();
    let services = world.app.services.clone();
    let mut restarted =
        App::new(services, dobby_app::Registry::new(&[Box::new(Recordings)]).unwrap());
    restarted.registry = Arc::clone(&world.app.registry);
    world.app = Arc::new(restarted);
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
        assert!(world.hear(1, 5_000).await.is_err());
    }
    world.test.transcriber.fail_next(ErrorKind::Internal);
    assert_eq!(world.hear(1, 5_000).await.unwrap(), Answer::Next(2));
    world.finished(said(0, 900, "It goes on."));
    assert_eq!(world.hear(2, 10_000).await.unwrap(), Answer::Next(3));
    assert_eq!(world.text().await, [(10_000, "It goes on.".into())]);
    let gaps = world.gaps().await;
    assert!(gaps.iter().all(|gap| gap.why == GapReason::Lost), "{gaps:?}");
    assert_eq!(gaps.last().map(|gap| gap.to_ms), Some(10_000));

    // The end breaks too: what was said before stays.
    world.test.transcriber.fail_next(ErrorKind::Internal);
    world.app.stop_recording(TOKEN, None).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    assert_eq!(world.text().await.len(), 1);
}

#[tokio::test]
async fn sound_without_a_word_of_text_has_failed_and_the_tab_hears_it() {
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.test.transcriber.fail_next(ErrorKind::Internal);
    world.app.stop_recording(TOKEN, Some(1)).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Failed));
    assert!(matches!(world.progress()[..], [_, _, NotesProgress::Failed(_)]));
}
