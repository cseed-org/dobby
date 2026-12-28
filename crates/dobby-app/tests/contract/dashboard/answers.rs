//! Reads what a real dashboard answered. `answers.json` has one successful answer for each route,
//! recorded while the dashboard's own `scripts/contract-check.mjs` ran at the commit it names, with
//! that script's made-up data. A new version of the dashboard needs new answers.
//! That data has no programs, and no event in the future, so those two lists are empty.

use super::{OFFICER, client::connect};
use dobby_core::ports::dashboard::{
    Approved, ChangeKind, Dashboard, DesignStage, DesignState, DesignType, EventChange, EventQuery,
    EventStatus, Filing, MeetingChange, MeetingKind, MeetingResult, NewDesign, NewMeeting,
    NewMeetingNote, NewPurchase, NoteAnswer, NoteKind, NoteState, NoteStatus, ProjectChange,
    PurchaseStatus, PurchaseType, Reader, Receipt, Recording, Revision, Urgency,
};
use jiff::civil::date;
use serde::Deserialize;
use serde_json::Value;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path_regex},
};

#[derive(Deserialize)]
struct Recorded {
    commit: String,
    answers: Vec<Answer>,
}

#[derive(Deserialize)]
struct Answer {
    method: String,
    /// With `*` for an ID.
    route: String,
    status: u16,
    body: Value,
}

async fn replay() -> MockServer {
    let recorded: Recorded = serde_json::from_str(include_str!("answers.json")).unwrap();
    assert_eq!(recorded.commit.len(), 40);
    let server = MockServer::start().await;
    for answer in recorded.answers {
        let route = answer.route.replace('*', "[^/]+");
        Mock::given(method(&*answer.method))
            .and(path_regex(format!("^/api/agent/dobby/{route}$")))
            .respond_with(ResponseTemplate::new(answer.status).set_body_json(answer.body))
            .expect(1..)
            .mount(&server)
            .await;
    }
    server
}

/// Every answer can be read, and none has a value that Dobby doesn't know. The server checks at the
/// end that no recorded route was left out.
#[tokio::test]
async fn every_real_answer_is_understood() {
    let server = replay().await;
    let port = connect(&server.uri());
    let (reader, seen) = (Reader::Officer(OFFICER), Revision::new("2026-12-01T00:00:00.000Z"));
    let by = Approved::new(OFFICER, "synthetic-key");

    let changes = port.changes(Some("synthetic")).await.unwrap();
    assert!(!changes.items.is_empty() && !changes.reset);
    assert!(changes.items.iter().all(|changed| changed.kind != ChangeKind::Other));
    let officers = port.officers().await.unwrap();
    assert!(officers.iter().any(|it| it.discord_id.is_some() && !it.teams.is_empty()));

    let events = port.events(reader, &EventQuery::default()).await.unwrap();
    let event = port.event(reader, "x").await.unwrap().unwrap();
    let changed = port.change_event(by.clone(), "x", &seen, &EventChange::default()).await.unwrap();
    for event in events.iter().chain([&event, &changed]) {
        assert_ne!(event.status, EventStatus::Other);
        assert_ne!(event.design.indicator, DesignState::Other);
    }

    port.programs(reader).await.unwrap();
    assert!(!port.projects(reader).await.unwrap().is_empty());
    let change = ProjectChange::default();
    port.change_project(by.clone(), "x", &seen, &change).await.unwrap();

    let mut meetings = port.calendar(reader, date(2026, 10, 1), date(2027, 1, 1)).await.unwrap();
    assert!(!meetings.is_empty());
    let new = NewMeeting {
        calendar_key: "internal".into(),
        title: "Synthetic".into(),
        description: None,
        location: None,
        starts_at: None,
        ends_at: None,
        tentative_from: Some(date(2027, 1, 12)),
        tentative_to: Some(date(2027, 1, 13)),
        invitees: vec![],
        send_invites: false,
    };
    meetings.push(port.create_meeting(by.clone(), &new).await.unwrap());
    let change = MeetingChange::default();
    meetings.push(port.change_meeting(by.clone(), "x", &seen, &change).await.unwrap());
    assert!(meetings.iter().all(|meeting| meeting.kind != MeetingKind::Other));
    assert!(meetings.iter().all(|meeting| meeting.guests.is_some()));
    let is_invited = |id: &str| {
        let guests = meetings.iter().filter_map(|meeting| meeting.guests.as_ref());
        guests.flat_map(|guests| &guests.officers).any(|officer| officer.id == id)
    };
    assert!(is_invited("user-marcus"));
    port.delete_meeting(by.clone(), "x", &seen).await.unwrap();

    let options = port.request_options(OFFICER).await.unwrap();
    assert!(!options.expense_accounts.is_empty() && !options.funds.is_empty());
    let new = NewPurchase {
        kind: PurchaseType::ClubPurchase,
        title: "Synthetic".into(),
        vendor: "Synthetic".into(),
        item_url: None,
        quantity: 1,
        unit_cost_cents: 100,
        tax_ship_cents: 0,
        expense_account_id: "a1".into(),
        fund_id: "f1".into(),
        event_id: None,
        justification: "Synthetic".into(),
        needed_by: None,
        submit: false,
    };
    let mut purchases = port.purchases(OFFICER).await.unwrap();
    purchases.push(port.create_purchase(by.clone(), &new).await.unwrap());
    purchases.push(port.submit_purchase(by.clone(), "x").await.unwrap());
    purchases.push(port.purchase(OFFICER, "x").await.unwrap().unwrap());
    assert!(purchases.iter().all(|purchase| purchase.status != PurchaseStatus::Other));
    let receipt =
        Receipt { name: "a.pdf".into(), content_type: "application/pdf", bytes: b"%PDF-".into() };
    port.attach_receipt(by.clone(), "x", &receipt).await.unwrap();

    let new = NewDesign {
        title: "Synthetic".into(),
        kind: DesignType::Poster,
        brief: "Synthetic".into(),
        formats: None,
        due_date: None,
        urgency: Urgency::Normal,
        event_id: None,
    };
    let mut designs = port.designs(OFFICER).await.unwrap();
    designs.push(port.create_design(by, &new).await.unwrap());
    designs.push(port.design(OFFICER, "x").await.unwrap().unwrap());
    assert!(designs.iter().all(|design| design.stage != DesignStage::Other));
    addresses(&port).await;
    notes(&port).await;
}

async fn addresses(port: &dyn Dashboard) {
    let nobody = port.are_active_officers(OFFICER, &["nobody@example.org".into()]).await.unwrap();
    assert_eq!(nobody, [false]);
    let by = Approved::new(OFFICER, "synthetic-key");
    let chosen = port.set_calendar_email(by, Some(&"synthetic@example.org".into())).await.unwrap();
    assert!(chosen.calendar_email.is_some() && chosen.effective_email == chosen.calendar_email);
    let account = port.calendar_email(OFFICER).await.unwrap();
    assert!(account.calendar_email.is_none() && account.account_email.is_some());
    assert_eq!(account.effective_email, account.account_email);
}

async fn notes(port: &dyn Dashboard) {
    let by = Filing::new(OFFICER, "synthetic-key");
    let new = NewMeetingNote {
        title: "Synthetic".into(),
        starts_at: "2026-12-26T19:00:00Z".parse().unwrap(),
        ends_at: None,
        recording: Recording::Processing,
        restricted: false,
        attendee_ids: vec![],
        event_id: None,
    };
    let failed = NoteState { recording: Recording::Failed, reason: Some("Synthetic") };
    let result = MeetingResult {
        starts_at: None,
        ends_at: None,
        attendee_ids: vec![],
        summary: String::new(),
        gaps: vec![],
        items: vec![],
    };
    for (answer, recording) in [
        (port.new_meeting_note(by, &new).await, Recording::Processing),
        (port.meeting_note(OFFICER, "x").await, Recording::Processing),
        (port.set_note_state(by, "x", &failed).await, Recording::Failed),
        (port.file_meeting_result(by, "x", &result).await, Recording::Done),
    ] {
        let NoteAnswer::Now(note) = answer.unwrap() else { panic!("{recording:?}") };
        assert_eq!((note.status, note.recording), (NoteStatus::Draft, Some(recording)));
        assert!(note.url.contains("/meeting-notes?id="), "{}", note.url);
        assert_eq!(note.draft.unwrap().kind, NoteKind::Discord);
    }
}
