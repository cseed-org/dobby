//! From what was heard to the draft on the dashboard.

use super::*;
use dobby_core::ports::discord::Destination;
use dobby_store::meetings::UnsentNotes;
use serde_json::json;

const SAID: &str = "so we agreed that the mixer is on the zanzibar lawn";

impl World {
    /// Stopped after 70 seconds, with a pause of a minute in between.
    async fn heard() -> Self {
        let world = Self::recording().await;
        world.finished(said(1_000, 2_000, SAID));
        world.hear(0, 0).await.unwrap();
        world.pass(65);
        let second = Piece { gap: GapReason::Paused, ..piece(1, 65_000) };
        world.app.take_piece(TOKEN, second).await.unwrap();
        world.stop(Some(2), 70_000).await.unwrap();
        assert_eq!(world.state().await, Some(RecordingState::Heard));
        world
    }

    fn model_answers(&self) {
        let quote = "the mixer is on the zanzibar lawn";
        let found = json!({"kind": "decision", "status": "decided",
            "text": "The mixer is on the zanzibar lawn", "about": [], "owner": null, "due": null,
            "sources": [{"source": 1, "quote": quote}]});
        self.test.model.will_say(json!({"items": [found]}).to_string());
        let lines = json!([{"source": 1, "text": "The mixer is on the zanzibar lawn"}]);
        let summary = json!({"text": "The lawn.", "sources": [1]});
        self.test.model.will_say(json!({"summary": summary, "lines": lines}).to_string());
    }

    /// What the model's runner has to do now.
    pub async fn file(&self) {
        let runner = JobRunner::new(Runner::Model, Duration::ZERO).unwrap();
        while runner.tick(&self.app).await.unwrap() {}
    }

    pub async fn later(&self, minutes: i64) {
        self.pass(minutes * 60);
        self.run_jobs().await;
        self.file().await;
    }

    pub fn dms(&self) -> Vec<String> {
        self.test.discord.edit(|state| {
            let to_kim = state.sent.iter().filter(|sent| sent.to == Destination::Person(KIM));
            to_kim.map(|sent| sent.message.text()).collect()
        })
    }

    fn requests(&self) -> usize {
        self.test.model.edit(|state| state.requests.len())
    }

    async fn unsent(&self) -> Option<UnsentNotes> {
        self.app.services.store.meetings().unsent_notes("m1", self.app.now()).await.unwrap()
    }

    fn away(&self, kind: Option<ErrorKind>) {
        self.test.dashboard.edit(|state| state.meeting_notes_fail = kind);
    }
}

#[tokio::test]
async fn what_was_heard_becomes_a_draft_and_is_deleted() {
    let world = World::heard().await;
    world.model_answers();
    world.file().await;
    let started = world.app.recording_of(TOKEN).await.unwrap().unwrap().started_at;
    let result = world.test.dashboard.edit(|state| note(state).result.clone()).unwrap();
    assert_eq!(result.starts_at, Some(started), "when it really began");
    assert!(result.ends_at > result.starts_at);
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.gaps, ["The recording was paused from 04:00 to 04:01."]);
    assert_eq!(world.stages(), [Stage::Recording, Stage::Processing, Stage::Processing]);

    assert_eq!(world.state().await, Some(RecordingState::Noted));
    assert!(world.text().await.is_empty());
    assert_eq!(world.gaps().await.len(), 1, "the page still shows them");
    let [dm] = &world.dms()[..] else { panic!("one message") };
    assert!(dm.contains("Your draft is ready") && !dm.contains("zanzibar"), "{dm}");
    world.later(60).await;
    assert_eq!((world.dms().len(), world.requests()), (1, 2), "once");
    world.later(74 * 60).await;
    assert_eq!(world.state().await, None);
}

/// The speech to text broke off, started again by itself, and said what it had lost.
#[tokio::test]
async fn the_draft_says_what_the_speech_to_text_lost() {
    let world = World::recording().await;
    world.finished(said(1_000, 2_000, SAID));
    for number in 0..24 {
        world.hear(number, u64::from(number) * 5_000).await.unwrap();
    }
    world.test.transcriber.edit(|state| state.lost = Some((60_000, 120_000)));
    world.stop(Some(24), 120_000).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    world.model_answers();
    world.file().await;
    let result = world.test.dashboard.edit(|state| note(state).result.clone()).unwrap();
    assert_eq!(result.gaps, ["Sound was lost from 04:01 to 04:02, so words can be missing."]);
}

#[tokio::test]
async fn silence_makes_an_empty_draft() {
    let world = World::recording().await;
    world.hear(0, 0).await.unwrap();
    world.stop(Some(1), 5_000).await.unwrap();
    world.state().await;
    world.file().await;
    assert_eq!(world.requests(), 0);
    assert_eq!(world.state().await, Some(RecordingState::Noted));
    assert!(world.dms()[0].contains("it is empty"), "{:?}", world.dms());
}

#[tokio::test]
async fn nothing_goes_out_for_someone_who_is_no_officer_any_more() {
    let result = |world: &World| world.test.dashboard.edit(|state| note(state).result.clone());
    // Before the first request to the model.
    let world = World::heard().await;
    world.test.discord.edit(|state| state.members.remove(&KIM));
    world.file().await;
    assert_eq!((world.requests(), world.state().await), (0, None));
    assert_eq!(world.stages().last(), Some(&Stage::Failed), "the draft doesn't wait for a day");

    // Nobody can tell: nothing is sent, and nothing is lost.
    let world = World::heard().await;
    world.test.discord.edit(|state| state.member_lookups_left = Some(0));
    world.file().await;
    assert_eq!((world.requests(), world.state().await), (0, Some(RecordingState::Heard)));

    // Right before the notes are filed, they are asked about again.
    world.model_answers();
    world.test.discord.edit(|state| state.member_lookups_left = Some(2));
    world.later(5).await;
    assert_eq!((world.requests(), result(&world)), (2, None));
    world.test.discord.edit(|state| {
        state.member_lookups_left = None;
        state.members.remove(&KIM)
    });
    world.later(5).await;
    assert_eq!((result(&world), world.state().await), (None, None));
    assert!(world.unsent().await.is_none());
}

#[tokio::test]
async fn notes_that_the_dashboard_took_are_not_made_again() {
    // Dobby stopped right after that.
    let world = World::heard().await;
    world.test.dashboard.edit(|state| note(state).note.recording = Some(Stage::Done));
    world.file().await;
    assert_eq!((world.requests(), world.state().await), (0, Some(RecordingState::Noted)));
    assert!(world.dms()[0].contains("Your draft is ready"), "{:?}", world.dms());
}

#[tokio::test]
async fn a_meeting_that_is_deleted_or_shared_costs_all_that_was_said() {
    for is_deleted in [true, false] {
        let world = World::heard().await;
        world.test.dashboard.edit(|state| {
            if is_deleted {
                state.meeting_notes.clear();
            } else {
                note(state).note.draft = None;
            }
        });
        world.file().await;
        assert_eq!(world.state().await, None, "{is_deleted}");
        assert_eq!((world.requests(), world.dms().len()), (0, 0));
    }
}

#[tokio::test]
async fn finished_notes_wait_for_the_dashboard_also_over_a_restart() {
    let mut world = World::heard().await;
    world.model_answers();
    world.test.dashboard.edit(|state| state.lose_next_answer = true);
    world.file().await;
    let kept = world.unsent().await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    world.away(Some(ErrorKind::Unavailable));
    world.later(5).await;
    let dms = world.dms();
    assert!(matches!(&dms[..], [one] if one.contains("tries again for a day")), "{dms:?}");

    world.restart();
    world.later(60).await;
    assert_eq!(world.dms().len(), 1, "it is said once");
    assert_eq!(world.unsent().await.unwrap().key, kept.key);
    world.away(None);
    world.later(60).await;
    assert_eq!(world.state().await, Some(RecordingState::Noted));
    assert!(world.unsent().await.is_none());
    assert_eq!((world.dms().len(), world.requests()), (2, 2), "the model isn't asked again");
}

#[tokio::test]
async fn after_a_day_it_gives_up_and_says_so_once() {
    let world = World::heard().await;
    world.away(Some(ErrorKind::Unavailable));
    world.later(0).await;
    for _ in 0..24 {
        world.later(60).await;
    }
    assert_eq!(world.state().await, Some(RecordingState::GivenUp));
    assert!(world.text().await.is_empty());
    let dms = world.dms();
    assert!(matches!(&dms[..], [_, last] if last.contains("couldn't make the notes")), "{dms:?}");

    // The dashboard hears of it when it is back.
    world.away(None);
    world.later(60).await;
    world.later(60).await;
    let reason = world.test.dashboard.edit(|state| note(state).reason);
    assert_eq!(world.stages().iter().filter(|stage| **stage == Stage::Failed).count(), 1);
    assert!(reason.is_some());
    assert_eq!((world.dms().len(), world.requests()), (2, 0));
}

#[tokio::test]
async fn after_giving_up_nothing_that_was_said_is_in_memory_either() {
    let world = World::heard().await;
    world.model_answers();
    world.test.dashboard.edit(|state| state.lose_next_answer = true);
    world.file().await;
    world.away(Some(ErrorKind::Unavailable));
    world.later(23 * 60).await;
    assert!(world.notes.holds_text().await, "they still wait");
    world.later(60).await;
    assert_eq!(world.state().await, Some(RecordingState::GivenUp));
    assert!(!world.notes.holds_text().await, "although the dashboard is still away");
    assert!(world.text().await.is_empty() && world.unsent().await.is_none());
    let dms = world.dms();
    assert!(matches!(&dms[..], [_, last] if last.contains("couldn't make the notes")), "{dms:?}");
}

/// Only its answer got lost, and nobody could ask it again within the day.
#[tokio::test]
async fn an_officer_whose_draft_has_its_notes_hears_so_also_after_a_day() {
    let world = World::heard().await;
    world.model_answers();
    world.test.dashboard.edit(|state| state.lose_next_answer = true);
    world.file().await;
    world.later(24 * 60).await;
    assert_eq!(world.state().await, Some(RecordingState::GivenUp));
    let dms = world.dms();
    assert!(matches!(&dms[..], [_, last] if last.contains("Your draft is ready")), "{dms:?}");
}

/// Its tab was closed, or Dobby was off: the meeting ended when the page was last there.
#[tokio::test]
async fn a_recording_that_ends_by_itself_ended_when_its_page_was_last_there() {
    for away_minutes in [36, 23 * 60] {
        let mut world = World::recording().await;
        world.finished(said(1_000, 2_000, SAID));
        world.hear(0, 0).await.unwrap();
        let last_there = world.app.now();
        world.run_jobs().await;
        world.restart();
        world.pass(away_minutes * 60);
        world.run_jobs().await;
        assert_eq!(world.state().await, Some(RecordingState::Heard));
        world.model_answers();
        world.file().await;
        let result = world.test.dashboard.edit(|state| note(state).result.clone()).unwrap();
        assert_eq!(result.ends_at, Some(last_there), "{away_minutes}");
        let is_silence = |gap: &String| gap.starts_with("The recorder heard nothing from");
        assert!(result.gaps.iter().any(is_silence), "{:?}", result.gaps);
    }

    // The day of its text counts from there too.
    let world = World::recording().await;
    world.finished(said(1_000, 2_000, SAID));
    world.hear(0, 0).await.unwrap();
    world.run_jobs().await;
    world.away(Some(ErrorKind::Unavailable));
    world.later(23 * 60).await;
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    assert_eq!(world.text().await.len(), 1);
    world.later(60).await;
    assert_eq!(world.state().await, Some(RecordingState::GivenUp));
    assert!(world.text().await.is_empty());
}

/// Dobby was off when the officer pressed Stop, and the page tried until it was back.
#[tokio::test]
async fn a_stop_that_comes_late_says_when_the_recording_ended() {
    let world = World::recording().await;
    let started = world.app.now();
    world.finished(said(1_000, 2_000, SAID));
    world.hear(0, 0).await.unwrap();
    world.run_jobs().await;
    world.pass(20 * 3600);
    world.stop(Some(1), 30 * 60_000).await.unwrap();
    assert_eq!(world.state().await, Some(RecordingState::Heard));
    let ended_at = world.app.recording_of(TOKEN).await.unwrap().unwrap().ended_at;
    assert_eq!(ended_at, Some(started + SignedDuration::from_mins(30)));
    // Its day is over four hours later, not a day later.
    world.pass(3 * 3600);
    world.run_jobs().await;
    assert_eq!(world.text().await.len(), 1);
    world.pass(2 * 3600);
    world.run_jobs().await;
    assert_eq!(world.state().await, Some(RecordingState::GivenUp));
    assert!(world.text().await.is_empty());
}

#[tokio::test]
async fn an_answer_that_can_not_be_used_three_times_is_the_end() {
    let world = World::heard().await;
    for _ in 0..3 {
        world.test.model.will_say("no JSON");
        world.test.model.will_say("no JSON");
        world.later(5).await;
    }
    assert_eq!(world.state().await, Some(RecordingState::GivenUp));
}

#[tokio::test]
async fn a_second_recording_waits_for_the_notes_of_the_first() {
    let world = World::heard().await;
    let again = world.app.begin_recording(new(KIM, 3)).await.unwrap();
    assert!(matches!(again, Some(Begun::Busy(first)) if first.state == RecordingState::Heard));
    // Another meeting doesn't.
    let other = world.app.begin_recording(new(TestApp::OFFICER, 4)).await.unwrap();
    assert!(matches!(other, Some(Begun::New(_))));
}

#[tokio::test]
async fn the_dashboard_hears_every_hour_that_dobby_is_at_it() {
    let world = World::heard().await;
    // The model is away.
    world.later(0).await;
    for _ in 0..3 {
        world.later(60).await;
    }
    let stages = world.stages();
    assert!(stages.iter().filter(|stage| **stage == Stage::Processing).count() >= 4, "{stages:?}");
}
