//! The same notes for a meeting that is on the dashboard already, from any transcript: what a recording uses.

use super::notes::{draft, filed, found, item, requests, result, world, written};
use dobby_app::meetings::{
    Delivery, Draft, Gap, Missing, Piece, Progress, Topic, Transcript, deliver, deliver_unsent,
};
use dobby_core::{
    ErrorKind,
    ports::dashboard::{
        Dashboard, Filing, NewMeetingNote, NoteAnswer, NoteEnd, NoteTarget, Recording,
    },
};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use std::time::Duration;
use tokio::time::Instant;

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

/// What somebody said, without a name, as speech to text gives it.
fn spoken(test: &TestApp, texts: &[&str]) -> Transcript {
    let at = test.app.now();
    let piece = |text: &&str| Piece {
        at,
        speaker: None,
        author: None,
        text: (**text).into(),
        source: None,
    };
    Transcript {
        pieces: texts.iter().map(piece).collect(),
        gaps: vec![Gap { from: at, until: None, why: Missing::TooMuch }],
    }
}

/// The recorder has its draft: here the fake makes one.
async fn on_the_dashboard(test: &TestApp) -> Draft {
    let new = NewMeetingNote {
        title: "Weekly".into(),
        starts_at: test.app.now(),
        ends_at: None,
        recording: Recording::Recording,
        restricted: true,
        attendee_ids: vec![],
        event_id: None,
    };
    let by = Filing::new(TestApp::OFFICER, "synthetic");
    let NoteAnswer::Now(note) = test.dashboard.new_meeting_note(by, &new).await.unwrap() else {
        panic!("it is made")
    };
    let topic = Topic { target: NoteTarget::Event("mixer".into()), name: "Spring mixer".into() };
    Draft {
        officer: TestApp::OFFICER,
        id: note.id,
        about: Some(topic),
        starts_at: Some(new.starts_at),
        ends_at: Some(new.starts_at + SignedDuration::from_mins(50)),
        give_up_at: new.starts_at + SignedDuration::from_hours(24),
    }
}

const SAID: &str = "so we agreed that it starts at 6";

#[tokio::test]
async fn a_transcript_without_names_gets_the_same_notes() {
    let test = world().await;
    let there = on_the_dashboard(&test).await;
    let transcript = spoken(&test, &["hello everyone", SAID]);
    found(&test, &[item("decision", "decided", "It starts at 6", None, 2, "it starts at 6")]);
    written(&test, "The start is at 6.", &[(1, "Starts at 6")]);
    let mut progress = Progress::default();
    let done = deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap();
    let url = draft(&test).note.url;
    assert_eq!(done, Delivery::Filed { url, has_notes: true });
    assert!(requests(&test)[0].contains("unknown speaker"));
    assert_eq!(
        filed(&test),
        [
            "The start is at 6.",
            "[mixer] decision: Spring mixer: It starts at 6",
            "The meeting was too long for Dobby: what came after 04:00 is not in the notes.",
        ]
    );
    let result = result(&test);
    assert_eq!((result.starts_at, result.ends_at), (there.starts_at, there.ends_at));
    assert!(result.attendee_ids.is_empty());
}

#[tokio::test]
async fn it_goes_on_where_it_stopped_and_a_deleted_meeting_ends_it() {
    let test = world().await;
    let there = on_the_dashboard(&test).await;
    let transcript = spoken(&test, &[SAID]);
    let mut progress = Progress::default();
    let late = deliver(&test.app, &there, &transcript, &mut progress, Instant::now()).await;
    assert_eq!(late.unwrap(), Delivery::GoOn);
    assert!(requests(&test).is_empty());

    found(&test, &[item("decision", "decided", "It starts at 6", None, 1, "it starts at 6")]);
    // The model is away for the second step.
    deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap_err();
    written(&test, "", &[(1, "Starts at 6")]);
    test.dashboard.edit(|state| state.meeting_notes.clear());
    let end = deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap();
    assert_eq!(end, Delivery::Over(NoteEnd::Gone));
    assert_eq!(requests(&test).len(), 3, "what was found is not asked for again");
}

#[tokio::test]
async fn finished_notes_can_be_sent_when_the_transcript_is_gone() {
    let test = world().await;
    let there = on_the_dashboard(&test).await;
    assert_eq!(deliver_unsent(&test.app, &there).await.unwrap(), None);
    test.dashboard.edit(|state| state.lose_next_answer = true);
    let (transcript, mut progress) = (spoken(&test, &[]), Progress::default());
    deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap_err();
    assert!(progress.is_written());
    let url = draft(&test).note.url;
    let sent = deliver_unsent(&test.app, &there).await.unwrap();
    assert_eq!(sent, Some(Delivery::Filed { url, has_notes: true }));
    assert_eq!(deliver_unsent(&test.app, &there).await.unwrap(), None);
}

#[tokio::test]
async fn without_the_list_of_events_it_is_linked_to_nothing() {
    let test = world().await;
    let there = Draft { about: None, ..on_the_dashboard(&test).await };
    let transcript = spoken(&test, &["so we agreed that the robot arm starts at 6"]);
    let of = Some("Robot arm");
    found(&test, &[item("decision", "decided", "It starts at 6", of, 1, "robot arm starts at 6")]);
    written(&test, "", &[(1, "Robot arm starts at 6")]);
    // The dashboard refuses the officer for a while.
    let set = |active| test.dashboard.edit(|state| state.officers[0].active = active);
    set(false);
    let mut progress = Progress::default();
    deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap_err();
    assert!(progress.is_written());
    set(true);
    deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap();
    assert_eq!(filed(&test)[1], "[] decision: Robot arm starts at 6");
}

#[tokio::test]
async fn what_a_recording_does_not_prove_is_counted_too() {
    let test = world().await;
    let there = on_the_dashboard(&test).await;
    let transcript = Transcript { gaps: vec![], ..spoken(&test, &[SAID]) };
    let wrong = |text: &str| item("decision", "decided", text, None, 1, "it starts at 6");
    found(&test, &[wrong("It starts at 7"), wrong("It starts at 8")]);
    let mut progress = Progress::default();
    let done = deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap();
    let url = draft(&test).note.url;
    assert_eq!(done, Delivery::Filed { url, has_notes: true });
    assert_eq!(filed(&test), ["", "2 could not be proven with what was said."]);
}

#[tokio::test]
async fn a_second_recording_is_not_taken_for_the_first() {
    let test = world().await;
    let there = on_the_dashboard(&test).await;
    let file = async |text: &str, quote: &str| {
        let transcript = Transcript { gaps: vec![], ..spoken(&test, &[quote]) };
        found(&test, &[item("decision", "decided", text, None, 1, quote)]);
        written(&test, "", &[(1, text)]);
        deliver(&test.app, &there, &transcript, &mut Progress::default(), soon()).await
    };
    test.dashboard.edit(|state| state.meeting_notes_fail = Some(ErrorKind::Unavailable));
    file("The mixer is on the lawn", "the mixer is on the lawn").await.unwrap_err();
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    file("The mixer is in the gym", "the mixer is in the gym").await.unwrap();
    let filed = filed(&test);
    assert!(filed.len() == 2 && filed[1].ends_with("The mixer is in the gym"), "{filed:?}");
}

#[tokio::test]
async fn the_notes_say_what_a_recording_misses_and_why() {
    let test = world().await;
    let there = on_the_dashboard(&test).await;
    let gap = |from, to, why| {
        let at = |minute| test.app.now() + SignedDuration::from_mins(minute);
        Gap { from: at(from), until: Some(at(to)), why }
    };
    let gaps = vec![
        gap(1, 2, Missing::Paused),
        gap(3, 13, Missing::NotHeard),
        gap(14, 16, Missing::Lost),
        gap(20, 20, Missing::Lost),
    ];
    let transcript = Transcript { pieces: vec![], gaps };
    let mut progress = Progress::default();
    deliver(&test.app, &there, &transcript, &mut progress, soon()).await.unwrap();
    assert_eq!(
        filed(&test),
        [
            "",
            "The recording was paused from 04:01 to 04:02.",
            "The recorder heard nothing from 04:03 to 04:13.",
            "Sound was lost from 04:14 to 04:16, so words can be missing.",
            "Sound was lost at about 04:20, so words can be missing.",
        ]
    );
}
