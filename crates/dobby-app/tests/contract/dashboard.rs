//! One check for the fake, the cache, and the real client in front of the simulated dashboard.

mod answers;
mod client;

use dobby_app::dashboard::Shared;
use dobby_core::{
    ids::UserId,
    ports::dashboard::{
        Dashboard, Filing, MeetingResult, NewMeetingNote, NoteAnswer, NoteEnd, NoteKind, NoteState,
        NoteStatus, Officer, Recording, Ref, RequestOptions,
    },
};
use dobby_testkit::{
    contract::{self, OnDashboard},
    dashboard::SimulatedDashboard,
    fakes::{FakeClock, FakeDashboard, NoteHere},
};
use serde_json::json;
use std::sync::Arc;

const OFFICER: UserId = UserId::new(100_000_000_000_000_001);
const EMAIL: &str = "sam@example.org";
const STRANGER: UserId = UserId::new(100_000_000_000_000_002);

fn fake() -> FakeDashboard {
    let fake = FakeDashboard::default();
    let choice = |id: &str| vec![Ref { id: id.into(), name: "Synthetic".into() }];
    fake.edit(|state| {
        let officer = FakeDashboard::officer("u1", OFFICER);
        state.officers.push(Officer { teams: choice("t1"), ..officer });
        state.addresses.insert(EMAIL.into(), "u1".into());
        let mut event = FakeDashboard::event("e1", "Synthetic mixer");
        event.location = Some("Hall".into());
        state.events.push(event);
        let mut unled = FakeDashboard::event("e2", "Synthetic talk");
        unled.lead = None;
        state.events.push(unled);
        state.projects.push(FakeDashboard::project("p1", "Synthetic project"));
        state.options =
            Some(RequestOptions { expense_accounts: choice("a1"), funds: choice("f1") });
    });
    fake
}

fn on_the_fake() -> OnDashboard {
    OnDashboard {
        officer: OFFICER,
        email: EMAIL.into(),
        stranger: STRANGER,
        event: "e1".into(),
        event_without_lead: "e2".into(),
        project: "p1".into(),
        team: "t1".into(),
    }
}

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    contract::dashboard(&fake(), &on_the_fake()).await;
    contract::guests(&fake(), &on_the_fake()).await;
    contract::meeting_notes(&fake(), &on_the_fake()).await;
}

#[tokio::test]
async fn an_officer_who_goes_on_in_the_draft_ends_it_for_dobby() {
    let fake = fake();
    let by = |key| Filing::new(OFFICER, key);
    let new = NewMeetingNote {
        title: "Synthetic".into(),
        starts_at: "2026-12-26T19:00:00Z".parse().unwrap(),
        ends_at: None,
        recording: Recording::Processing,
        restricted: false,
        attendee_ids: vec![],
        event_id: None,
    };
    fake.new_meeting_note(by("synthetic-1"), &new).await.unwrap();
    let change = |change: fn(&mut NoteHere)| {
        fake.edit(|state| {
            change(&mut state.meeting_notes[0]);
            state.meeting_notes[0].note.id.clone()
        })
    };
    let id = change(|here| here.note.draft.as_mut().unwrap().text_edited = true);
    let result = |summary: &str| MeetingResult {
        starts_at: None,
        ends_at: None,
        attendee_ids: vec![],
        summary: summary.into(),
        gaps: vec![],
        items: vec![],
    };
    let first = fake.file_meeting_result(by("synthetic-2"), &id, &result("one")).await.unwrap();
    assert!(matches!(first, NoteAnswer::Now(_)), "the first result is always taken");
    let second = fake.file_meeting_result(by("synthetic-3"), &id, &result("two")).await.unwrap();
    assert_eq!(second, NoteAnswer::Over(NoteEnd::Edited));
    change(|here| (here.note.status, here.note.draft) = (NoteStatus::Shared, None));
    let shared = fake.file_meeting_result(by("synthetic-4"), &id, &result("two")).await.unwrap();
    assert_eq!(shared, NoteAnswer::Over(NoteEnd::NotDraft));
    let state = NoteState { recording: Recording::Processing, reason: None };
    let state = fake.set_note_state(by("synthetic-5"), &id, &state).await.unwrap();
    assert_eq!(state, NoteAnswer::Over(NoteEnd::NotDraft), "also before it is done");
}

#[tokio::test]
async fn the_client_and_the_simulated_dashboard_keep_the_contract() {
    let dashboard = SimulatedDashboard::start();
    dashboard.put_behind_access();
    let officer = dashboard.officer(OFFICER, "Sam");
    dashboard.set_email(&officer, EMAIL);
    dashboard.edit(&officer, &json!({"teams": [{"id": "team-1", "name": "Synthetic"}]}));
    let there = OnDashboard {
        officer: OFFICER,
        email: EMAIL.into(),
        stranger: STRANGER,
        event: dashboard.event("Synthetic mixer", &json!({"location": "Hall"})),
        event_without_lead: dashboard.event("Synthetic talk", &json!({"lead": null})),
        project: dashboard.project("Synthetic project", &json!({})),
        team: "team-1".into(),
    };
    contract::dashboard(&client::connect(dashboard.url()), &there).await;
    // Another client, because each allows a person only so many reads a minute.
    contract::guests(&client::connect(dashboard.url()), &there).await;
    contract::meeting_notes(&client::connect(dashboard.url()), &there).await;
}

/// The simulation refuses as the real one does once an officer goes on by themselves.
#[tokio::test]
async fn the_client_hears_why_a_draft_is_over() {
    let dashboard = SimulatedDashboard::start();
    dashboard.put_behind_access();
    let officer = dashboard.officer(OFFICER, "Sam");
    let gone = dashboard.officer(UserId::new(100_000_000_000_000_003), "Ada");
    dashboard.edit(&gone, &json!({"active": false}));
    let id = dashboard.meeting_draft(&officer, "Synthetic");
    let client = client::connect(dashboard.url());
    let NoteAnswer::Now(note) = client.meeting_note(OFFICER, &id).await.unwrap() else {
        panic!("it is a draft")
    };
    assert_eq!((note.recording, note.draft.unwrap().kind), (None, NoteKind::InPerson));

    dashboard.edit(&id, &json!({"textEdited": true}));
    let by = |key| Filing::new(OFFICER, key);
    let result = |summary: &str| MeetingResult {
        starts_at: None,
        ends_at: None,
        attendee_ids: vec![officer.clone(), gone.clone()],
        summary: summary.into(),
        gaps: vec![],
        items: vec![],
    };
    let first = client.file_meeting_result(by("synthetic-1"), &id, &result("one")).await.unwrap();
    assert!(matches!(first, NoteAnswer::Now(_)), "the first result is always taken");
    let second = client.file_meeting_result(by("synthetic-2"), &id, &result("two")).await.unwrap();
    assert_eq!(second, NoteAnswer::Over(NoteEnd::Edited));
    let saved = dashboard.record(&id).unwrap();
    assert_eq!(saved["result"]["summary"], "one");
    let there = json!([{"id": officer, "name": "Sam"}]);
    assert_eq!(saved["attendees"], there, "nobody who has left");

    dashboard.edit(&id, &json!({"status": "shared"}));
    let third = client.file_meeting_result(by("synthetic-3"), &id, &result("two")).await.unwrap();
    assert_eq!(third, NoteAnswer::Over(NoteEnd::NotDraft));
    let state = NoteState { recording: Recording::Processing, reason: None };
    let state = client.set_note_state(by("synthetic-4"), &id, &state).await.unwrap();
    assert_eq!(state, NoteAnswer::Over(NoteEnd::NotDraft));

    let other = dashboard.officer(STRANGER, "Robin");
    let theirs = dashboard.meeting_draft(&other, "Synthetic");
    let gone = client.meeting_note(OFFICER, &theirs).await.unwrap();
    assert_eq!(gone, NoteAnswer::Over(NoteEnd::Gone), "it is somebody else's");
    assert_eq!(dashboard.unexpected(), [""; 0]);
}

/// Above all: what was just written is never hidden by an older answer.
#[tokio::test]
async fn the_cache_keeps_the_contract() {
    let clock = FakeClock::at("2026-12-26T12:00:00Z".parse().unwrap());
    let shared = Shared::new(Arc::new(fake()), Arc::new(clock));
    contract::dashboard(&shared, &on_the_fake()).await;
    contract::guests(&shared, &on_the_fake()).await;
    contract::meeting_notes(&shared, &on_the_fake()).await;
}
