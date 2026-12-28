//! The notes of a recorded meeting, from what was heard to the officer's draft on the dashboard. What was
//! heard is put in the database: the sound, the recorder's page and the speech to text have tests of their own.

use dobby_core::{Sensitive, transcription::Segment};
use dobby_store::{
    Store,
    recordings::{Begun, GapReason, NewRecording, Progress, RecordingEnd, RecordingState},
};
use dobby_testkit::{
    Simulation,
    dashboard::{Failure, SimulatedDashboard},
    model::Answer,
};
use jiff::Timestamp;
use serde_json::json;

const SAID: &str = "so we agreed that the mixer is on the zanzibar lawn";
const NOTED: &str = "The mixer is on the zanzibar lawn";
const READY: &str = "Your draft is ready";

/// The database, while the program is off.
fn with_store<T>(club: &Simulation, run: impl AsyncFnOnce(Store) -> T) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async { run(Store::open(&club.dobby.database()).unwrap()).await })
}

#[test]
fn notes_that_a_crash_interrupted_are_filed_once_and_what_was_said_is_deleted() {
    let dashboard = SimulatedDashboard::start();
    let mut club = Simulation::with(env!("CARGO_BIN_EXE_dobby"), &dashboard.settings());
    club.dobby.secret("DASHBOARD_TOKEN_FILE", SimulatedDashboard::TOKEN);
    dashboard.set_time(Simulation::START);
    let sam = club.officer("Sam");
    let draft = dashboard.meeting_draft(&dashboard.officer(sam, "Sam"), "Synthetic weekly");
    let [began, ended]: [Timestamp; 2] =
        ["2026-12-26T19:00:00Z", "2026-12-26T19:30:00Z"].map(|time| time.parse().unwrap());
    let recording = with_store(&club, async |store| {
        let recordings = store.recordings();
        let new = NewRecording {
            meeting: draft.clone(),
            officer: sam,
            token: [7; 32],
            form_key: "synthetic".into(),
        };
        let Begun::New(recording) = recordings.begin(new, began).await.unwrap() else {
            panic!("nothing else is recorded")
        };
        let id = recording.id;
        recordings.ready(id, began).await.unwrap();
        let text = vec![Segment { start_ms: 1_000, end_ms: 4_000, text: Sensitive::from(SAID) }];
        let heard = Progress { piece: 0, heard_ms: 1_800_000, gaps: vec![], text };
        assert!(recordings.took(id, heard, ended).await.unwrap());
        let end = RecordingEnd { ended_at: ended, at_ms: 1_800_000, why: GapReason::Lost };
        assert!(recordings.stop(id, Some(sam), end, ended).await.unwrap());
        let state = recordings.finish(id, vec![], vec![]).await.unwrap();
        assert_eq!(state, RecordingState::Heard);
        id
    });

    club.start();
    let quote = "the mixer is on the zanzibar lawn";
    let found = json!({"kind": "decision", "status": "decided", "text": NOTED, "about": [],
        "owner": null, "due": null, "sources": [{"source": 1, "quote": quote}]});
    club.model.answer_next(Answer::Text(json!({"items": [found]}).to_string()));
    let summary = json!({"text": "The lawn.", "sources": [1]});
    let lines = json!([{"source": 1, "text": NOTED}]);
    club.model.answer_next(Answer::Text(json!({"summary": summary, "lines": lines}).to_string()));

    // The dashboard has saved the notes, and Dobby still waits for the answer.
    let filing = format!("PUT meeting-notes/{draft}/result");
    dashboard.fail_when(&filing, Failure::Hangs);
    let due = "2026-12-26T21:01:00Z";
    dashboard.set_time(due);
    club.discord.set_time(due);
    club.dobby.move_clock(due);
    dashboard.wait_for_request(&filing);
    club.dobby.kill();
    let dm = club.discord.dm(sam);
    assert!(club.discord.seen_by(sam, dm).is_empty(), "nobody was told yet");

    club.start();
    for time in ["2026-12-26T22:05:00Z", "2026-12-26T23:05:00Z"] {
        dashboard.set_time(time);
        club.set_time(time);
    }
    let seen = club.discord.seen_by(sam, dm);
    assert!(matches!(&seen[..], [told] if told.text.contains(READY)), "once: {seen:?}");
    assert!(!seen[0].text.contains("zanzibar"), "{seen:?}");
    assert_eq!(club.model.requests().len(), 2, "the notes are not written again");

    let saved = dashboard.record(&draft).unwrap();
    assert_eq!((&saved["recording"], &saved["status"]), (&json!("done"), &json!("draft")));
    let time = |name: &str| saved[name].as_str().unwrap().parse::<Timestamp>().unwrap();
    assert_eq!([time("startsAt"), time("endsAt")], [began, ended], "when it really was");
    let result = &saved["result"];
    assert_eq!(result["items"].as_array().map(Vec::len), Some(1), "{result}");
    assert!(result["items"][0]["text"].as_str().unwrap().contains("zanzibar"), "{result}");
    let writes = dashboard.writes();
    let sent: Vec<_> = writes.iter().filter(|it| it.path.ends_with("/result")).collect();
    assert_eq!(sent.len(), 2, "{writes:?}");
    assert_eq!((&sent[0].key, &sent[0].body), (&sent[1].key, &sent[1].body), "the same again");
    assert_eq!(dashboard.unexpected(), [""; 0]);

    assert!(!club.dobby.log().contains("zanzibar"));
    club.dobby.kill();
    let left = with_store(&club, async |store| {
        let unsent = store.meetings().unsent_notes(&draft, ended).await.unwrap();
        (store.recordings().text(recording).await.unwrap().len(), unsent.is_none())
    });
    assert_eq!(left, (0, true), "nothing of it is kept");
    club.start();
    club.end();
}
