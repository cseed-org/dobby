//! What only HTTP can show.

use super::OFFICER;
use dobby_app::dashboard::{Access, Client, Connection};
use dobby_core::{
    ErrorKind, Sensitive,
    ports::dashboard::{
        Approved, BotStatus, Certainty, ChangeKind, Dashboard, DesignState, EventQuery,
        EventStatus, EventTime, Filing, MeetingResult, Moment, NewMeeting, NewMeetingNote,
        NoteAnswer, NoteEnd, NoteItem, NoteItemKind, NoteKind, NoteState, NoteStatus, Reader,
        Receipt, Recording, Told,
    },
};
use dobby_testkit::{dashboard::SimulatedDashboard, fakes::FakeClock};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{
        any, body_json, body_partial_json, header, method, path, query_param,
        query_param_is_missing,
    },
};

const BY: Approved<'_> = Approved::new(OFFICER, "synthetic-key");
const FILING: Filing<'_> = Filing::new(OFFICER, "synthetic-key");

fn connection(url: &str) -> Connection {
    let access = Access {
        id: SimulatedDashboard::ACCESS_ID.into(),
        secret: SimulatedDashboard::ACCESS_SECRET.into(),
    };
    let (token, version) = (SimulatedDashboard::TOKEN.into(), "1.0.0".into());
    Connection { url: url.into(), token, access: Some(access), version }
}

fn refusal(status: u16, code: &str) -> ResponseTemplate {
    let body = json!({"error": {"code": code, "message": "synthetic server text"}});
    ResponseTemplate::new(status).set_body_json(body)
}

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::at("2026-12-26T12:00:00Z".parse().unwrap()))
}

pub fn connect(url: &str) -> Client {
    Client::new(Some(&connection(url)), Duration::from_millis(1), clock()).unwrap()
}

/// Answers every request in the same way, and checks how many there were.
async fn answering(answer: ResponseTemplate, times: u64) -> (MockServer, Client) {
    let server = MockServer::start().await;
    Mock::given(any()).respond_with(answer).expect(times).mount(&server).await;
    let client = connect(&server.uri());
    (server, client)
}

fn event() -> Value {
    json!({
        "id": "e1", "name": "Synthetic mixer", "status": "draft",
        "startsAt": "2027-01-09T02:00:00.000Z", "endsAt": null,
        "tentativeFrom": null, "tentativeTo": null, "location": "Hall", "capacity": 80,
        "lumaUrl": "https://luma.com/synthetic", "lead": {"id": "u1", "name": "Sam"},
        "hosts": [{"id": "u1", "name": "Sam"}], "hostTeams": [{"id": "t1", "name": "Events"}],
        "design": {"indicator": "needs-design", "open": 1, "dueDate": "2027-01-05"},
        "purchases": {"waiting": 1, "approved": 2, "done": 3, "neededBy": "2027-01-06"},
        "rsvps": {"registered": 41, "checkedIn": 0}, "updatedAt": "2026-12-20T08:00:00.123Z",
        "addedLater": true,
    })
}

#[tokio::test]
async fn an_event_is_read_whole() {
    let (_server, client) =
        answering(ResponseTemplate::new(200).set_body_json(json!({"event": event()})), 1).await;
    let event = client.event(Reader::Officer(OFFICER), "e1").await.unwrap().unwrap();
    assert_eq!(event.status, EventStatus::Draft);
    assert_eq!(event.design.indicator, DesignState::NeedsDesign);
    assert_eq!((event.purchases.waiting, event.rsvps.registered), (1, 41));
    assert_eq!(event.host_teams[0].name.expose(), "Events");
    assert_eq!(event.updated_at.as_str(), "2026-12-20T08:00:00.123Z", "sent back as it came");
}

#[tokio::test]
async fn programs_and_changes_are_read() {
    let server = MockServer::start().await;
    let programs = json!({"programs": [{
        "id": "g1", "name": "Synthetic night", "track": "Launchpad", "weekday": 2,
        "startTime": "18:00", "durationMin": 90, "location": "Lab", "startsOn": "2027-01-05",
        "endsOn": "2027-03-12", "exceptions": [{"onDate": "2027-01-19", "kind": "skip",
            "newStartsAt": null, "newEndsAt": null, "newLocation": null}],
    }]});
    let changes = json!({"items": [
        {"type": "purchase_request", "id": "r1", "officerId": "u1"},
        {"type": "event", "id": "e1", "officerId": null},
        {"type": "added_later", "id": "x", "officerId": null},
    ], "cursor": "c2", "more": true, "reset": false});
    for (place, body) in [("programs", programs), ("changes", changes)] {
        Mock::given(path(format!("/api/agent/dobby/{place}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
    }
    let client = connect(&server.uri());
    let programs = client.programs(Reader::Dobby).await.unwrap();
    assert_eq!(programs[0].exceptions[0].kind, "skip");
    let changes = client.changes(Some("c1")).await.unwrap();
    let kinds: Vec<_> = changes.items.iter().map(|item| item.kind).collect();
    assert_eq!(kinds, [ChangeKind::PurchaseRequest, ChangeKind::Event, ChangeKind::Other]);
    assert!(changes.more);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[1].url.query(), Some("cursor=c1"));
    assert!(!requests[0].headers.contains_key("x-dobby-officer"), "Dobby reads for itself");
}

#[tokio::test]
async fn events_are_read_page_by_page() {
    let server = MockServer::start().await;
    let page = |next: Value| {
        ResponseTemplate::new(200).set_body_json(json!({"items": [event()], "nextCursor": next}))
    };
    Mock::given(query_param_is_missing("cursor"))
        .respond_with(page(json!("p2")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(query_param("cursor", "p2"))
        .respond_with(page(Value::Null))
        .expect(1)
        .mount(&server)
        .await;
    let events = connect(&server.uri()).events(Reader::Dobby, &EventQuery::default()).await;
    assert_eq!(events.unwrap().len(), 2);
}

#[tokio::test]
async fn each_page_and_each_try_counts_toward_a_persons_share() {
    let page = |next| json!({"items": [event()], "nextCursor": next});
    // Three pages an answer, and twenty requests a minute: six answers and two pages.
    let server = MockServer::start().await;
    for (cursor, next) in [("p2", Some("p3")), ("p3", None)] {
        Mock::given(query_param("cursor", cursor))
            .respond_with(ResponseTemplate::new(200).set_body_json(page(next)))
            .mount(&server)
            .await;
    }
    Mock::given(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(Some("p2"))))
        .mount(&server)
        .await;
    let client = connect(&server.uri());
    let all = EventQuery { when: EventTime::All, ..EventQuery::default() };
    let ask = |reader| client.events(reader, &all);
    for _ in 0..6 {
        assert_eq!(ask(Reader::Officer(OFFICER)).await.unwrap().len(), 3);
    }
    let limited = ask(Reader::Officer(OFFICER)).await.unwrap_err();
    assert_eq!(limited.kind(), ErrorKind::RateLimited);
    assert_eq!(server.received_requests().await.unwrap().len(), 20);
    ask(Reader::Dobby).await.unwrap();

    let (server, client) = answering(ResponseTemplate::new(502), 20).await;
    for _ in 0..7 {
        client.event(Reader::Officer(OFFICER), "e1").await.unwrap_err();
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 20);
}

#[tokio::test]
async fn a_read_is_tried_three_times_and_a_write_only_again_after_a_timeout() {
    for (answer, kind, writes) in [
        (refusal(500, "internal"), ErrorKind::Unavailable, 1),
        (ResponseTemplate::new(504), ErrorKind::Timeout, 2),
        (ResponseTemplate::new(200).set_body_string("{not json"), ErrorKind::Unavailable, 1),
        (ResponseTemplate::new(200).set_body_json(json!({})), ErrorKind::Unavailable, 1),
    ] {
        let (_reads, client) = answering(answer.clone(), 3).await;
        let error = client.event(Reader::Dobby, "e1").await.unwrap_err();
        assert_eq!(error.kind(), kind);
        let (_writes, client) = answering(answer, writes).await;
        let error = client.submit_purchase(BY, "r1").await.unwrap_err();
        assert!(!error.kind().had_no_effect(), "it may have been saved");
    }
}

#[tokio::test]
async fn a_read_works_again_after_a_short_failure() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"event": event()})))
        .mount(&server)
        .await;
    let found = connect(&server.uri()).event(Reader::Dobby, "e1").await.unwrap();
    assert!(found.is_some());
}

#[tokio::test]
async fn refusals_are_told_apart_and_never_quote_the_server() {
    use ErrorKind::*;
    let login = ResponseTemplate::new(302).insert_header("location", "https://login.example.org");
    let door = "Cloudflare Access";
    for (answer, kind, says) in [
        (refusal(401, "unauthorized"), NotConfigured, "no longer accepts Dobby's token"),
        (ResponseTemplate::new(401), NotConfigured, door),
        (ResponseTemplate::new(403).set_body_string("<html>"), NotConfigured, door),
        (login, NotConfigured, door),
        (refusal(403, "forbidden"), NotAllowed, "doesn't allow that"),
        (refusal(403, "onboarding_required"), NotAllowed, "Finish setting up"),
        (refusal(400, "bad_request"), InvalidInput, "didn't accept that"),
        (refusal(409, "conflict"), Conflict, "changed on the dashboard"),
        (refusal(503, "not_configured"), NotConfigured, "isn't set up for that"),
        (refusal(507, "storage_quota"), InvalidInput, "full or busy"),
    ] {
        let (_server, client) = answering(answer, 1).await;
        let error = client.submit_purchase(BY, "r1").await.unwrap_err();
        assert_eq!(error.kind(), kind, "{says}");
        assert!(error.user_text().contains(says), "{}", error.user_text());
        assert!(!format!("{error} {error:?}").contains("synthetic server text"));
    }
}

#[tokio::test]
async fn a_write_that_came_too_fast_is_sent_again_with_the_same_key() {
    let server = MockServer::start().await;
    let busy = refusal(429, "rate_limited").insert_header("retry-after", "1");
    Mock::given(method("DELETE")).respond_with(busy).up_to_n_times(1).mount(&server).await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .mount(&server)
        .await;
    let seen = dobby_core::ports::dashboard::Revision::new("2026-12-20T08:00:00.123Z");
    let start = Instant::now();
    connect(&server.uri()).delete_meeting(BY, "m1", &seen).await.unwrap();
    assert!(start.elapsed() >= Duration::from_secs(1), "it waits as long as it was told");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(request.headers["idempotency-key"], "synthetic-key");
        let (name, value) = request.url.query_pairs().next().unwrap();
        assert_eq!((&*name, &*value), ("expectedUpdatedAt", "2026-12-20T08:00:00.123Z"));
    }
}

/// The first try got no answer in time, and the second one this answer.
async fn delete_after_a_timeout(second: ResponseTemplate) -> dobby_core::Result<()> {
    let server = MockServer::start().await;
    let late = Mock::given(any()).respond_with(ResponseTemplate::new(504));
    late.up_to_n_times(1).mount(&server).await;
    Mock::given(any()).respond_with(second).expect(1).mount(&server).await;
    let seen = dobby_core::ports::dashboard::Revision::new("2026-12-20T08:00:00.123Z");
    let deleted = connect(&server.uri()).delete_meeting(BY, "m1", &seen).await;
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().all(|it| it.headers["idempotency-key"] == "synthetic-key"));
    deleted
}

#[tokio::test]
async fn a_write_without_an_answer_in_time_is_sent_once_more_with_the_same_key() {
    let done = ResponseTemplate::new(200).set_body_json(json!({"ok": true}));
    delete_after_a_timeout(done).await.unwrap();
    // A refusal says nothing about the first one, which may have been saved.
    for (status, code) in [(401, "unauthenticated"), (403, "forbidden"), (409, "conflict")] {
        let error = delete_after_a_timeout(refusal(status, code)).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsure, "{status}");
        assert_eq!(error.user_text(), ErrorKind::Unsure.user_text());
    }
}

fn status() -> BotStatus {
    let started_at = "2026-12-27T18:00:00Z".parse().unwrap();
    BotStatus { version: "1.0.0".into(), started_at, practice_mode: None, checks: vec![] }
}

#[tokio::test]
async fn how_dobby_is_goes_to_the_route_of_all_bots() {
    // As the dashboard's contract has it. To be replaced by one from the running dashboard.
    let answer = json!({"apiVersion": 1, "features": ["launchpad-roles", "dobby"],
        "clubTimezone": "America/Los_Angeles", "now": "2026-12-27T18:01:00.000Z",
        "key": {"expiresAt": "2027-01-20T08:00:00.000Z"}, "addedLater": 1});
    let (server, client) = answering(ResponseTemplate::new(200).set_body_json(answer), 1).await;
    let Told::Heard(answer) = client.tell(&status()).await.unwrap() else { panic!("not heard") };
    assert_eq!(answer.features, ["launchpad-roles", "dobby"]);
    assert_eq!(answer.club_time_zone.as_deref(), Some("America/Los_Angeles"));
    let end = answer.key.unwrap().expires_at.unwrap();
    assert_eq!(end.to_string(), "2027-01-20T08:00:00Z");

    let request = &server.received_requests().await.unwrap()[0];
    assert_eq!((request.method.as_str(), request.url.path()), ("POST", "/api/bot/status"));
    let sent: Value = request.body_json().unwrap();
    let expected = json!({"version": "1.0.0", "startedAt": "2026-12-27T18:00:00Z",
        "practiceMode": null, "checks": []});
    assert_eq!(sent, expected);
    assert_eq!(request.headers["user-agent"], "dobby/1.0.0");
    assert!(request.headers.contains_key("authorization"));
    assert!(request.headers.contains_key("cf-access-client-id"));
    for other in ["x-dobby-officer", "idempotency-key"] {
        assert!(!request.headers.contains_key(other), "{other}");
    }
}

#[tokio::test]
async fn whoever_turns_the_status_away_is_told_apart_and_asked_once() {
    let login = ResponseTemplate::new(302).insert_header("location", "https://login.example.org");
    for (answer, told) in [
        (refusal(404, "not_found"), Told::TooOld),
        (ResponseTemplate::new(404), Told::TooOld),
        (refusal(401, "unauthenticated"), Told::KeyRefused),
        (refusal(403, "forbidden"), Told::NotOnlyDobbys),
        (ResponseTemplate::new(401), Told::StoppedAtTheDoor),
        (ResponseTemplate::new(403).set_body_string("<html>"), Told::StoppedAtTheDoor),
        (login, Told::StoppedAtTheDoor),
        (ResponseTemplate::new(200).set_body_json(json!({})), Told::Heard(Default::default())),
    ] {
        let (_server, client) = answering(answer, 1).await;
        assert_eq!(client.tell(&status()).await.unwrap(), told);
    }
    for (answer, kind) in [
        (refusal(400, "bad_request"), ErrorKind::InvalidInput),
        (refusal(413, "too_large"), ErrorKind::InvalidInput),
        (refusal(429, "rate_limited"), ErrorKind::RateLimited),
        (refusal(500, "internal"), ErrorKind::Unavailable),
        (ResponseTemplate::new(504), ErrorKind::Timeout),
    ] {
        let (_server, client) = answering(answer, 1).await;
        assert_eq!(client.tell(&status()).await.unwrap_err().kind(), kind);
    }
}

#[tokio::test]
async fn a_write_that_stays_too_fast_ends_as_unsure() {
    let busy = |wait: &str| refusal(429, "rate_limited").insert_header("retry-after", wait);
    // Three tries, or none after a wait that is longer than an action may take.
    for (wait, tries) in [("0", 3), ("3600", 1)] {
        let (_server, client) = answering(busy(wait), tries).await;
        let error = client.submit_purchase(BY, "r1").await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsure);
    }
    let (_server, client) = answering(busy("0"), 1).await;
    let error = client.event(Reader::Dobby, "e1").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::RateLimited, "a read isn't tried again");
}

#[tokio::test]
async fn a_dashboard_that_is_down_is_unavailable() {
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    let client = connect(&address);
    let read = client.officers().await.unwrap_err();
    let write = client.submit_purchase(BY, "r1").await.unwrap_err();
    assert_eq!((read.kind(), write.kind()), (ErrorKind::Unavailable, ErrorKind::Unavailable));
}

#[tokio::test]
async fn whose_an_address_is_stays_unknown_if_the_dashboard_does_not_say() {
    let ask = async |client: Client| {
        let addresses = ["ada@example.org".into(), "b@example.org".into()];
        client.are_active_officers(OFFICER, &addresses).await
    };
    let answer =
        |active: Value| ResponseTemplate::new(200).set_body_json(json!({"active": active}));
    let (server, client) = answering(answer(json!([true, false])), 1).await;
    assert_eq!(ask(client).await.unwrap(), [true, false]);
    let request = &server.received_requests().await.unwrap()[0];
    let sent: Value = request.body_json().unwrap();
    assert_eq!(sent, json!({"emails": ["ada@example.org", "b@example.org"]}));
    assert_eq!(request.url.path(), "/api/agent/dobby/officers/check");
    assert_eq!(request.url.query(), None);
    assert_eq!(request.headers["x-dobby-officer"], OFFICER.to_string().as_str());
    let (_server, client) = answering(answer(json!([true])), 1).await;
    assert_eq!(ask(client).await.unwrap_err().kind(), ErrorKind::Unavailable);
    // A dashboard without this route.
    let (_server, client) = answering(refusal(404, "not_found"), 1).await;
    assert_eq!(ask(client).await.unwrap_err().kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn more_addresses_than_the_dashboard_takes_are_asked_in_parts() {
    let dashboard = SimulatedDashboard::start();
    let officer = dashboard.officer(OFFICER, "Sam");
    dashboard.set_email(&officer, "a11@example.org");
    let address = |n| Sensitive::from(format!("a{n}@example.org").as_str());
    let addresses: Vec<_> = (0..12).map(address).collect();
    let client = connect(dashboard.url());
    let answers = client.are_active_officers(OFFICER, &addresses).await.unwrap();
    assert_eq!(answers, [[false; 11].as_slice(), &[true]].concat(), "in the order asked");
    let sizes = dashboard.requests().into_iter();
    let sizes: Vec<_> = sizes.map(|it| it.body["emails"].as_array().unwrap().len()).collect();
    assert_eq!((sizes, dashboard.unexpected()), (vec![10, 2], vec![]));
    assert!(client.are_active_officers(OFFICER, &[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_id_cannot_lead_to_another_route() {
    let (server, client) = answering(refusal(404, "not_found"), 1).await;
    assert_eq!(client.event(Reader::Dobby, "../officers?x=1#y").await.unwrap(), None);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[0].url.path(), "/api/agent/dobby/events/..%2Fofficers%3Fx=1%23y");
}

#[tokio::test]
async fn a_receipt_is_sent_whole_with_a_harmless_name() {
    let answer = ResponseTemplate::new(200).set_body_json(json!({"attachment": {}}));
    let (server, client) = answering(answer, 1).await;
    // Holds what usually parts a form.
    let bytes = b"\r\n--dobby-receipt-00000000--\r\n\0\xff".to_vec();
    let name = "../\"rec\r\neipt\".pdf";
    let receipt =
        Receipt { name: name.into(), content_type: "application/pdf", bytes: bytes.clone() };
    client.attach_receipt(BY, "r1", &receipt).await.unwrap();
    let request = &server.received_requests().await.unwrap()[0];
    let sent = String::from_utf8_lossy(&request.body);
    assert!(sent.contains("filename=\"..receipt.pdf\"\r\nContent-Type: application/pdf"), "{sent}");
    assert!(request.body.windows(bytes.len()).any(|part| part == bytes));
    let boundary = request.headers["content-type"].to_str().unwrap();
    assert!(boundary.ends_with("dobby-receipt-00000001"), "{boundary}");
}

#[tokio::test]
async fn an_all_day_meeting_says_so() {
    let server = MockServer::start().await;
    Mock::given(body_partial_json(json!({"allDay": true, "startsAt": "2027-01-12"})))
        .respond_with(refusal(409, "conflict"))
        .expect(1)
        .mount(&server)
        .await;
    let day = |text| Some(Moment::parse(text).unwrap());
    let meeting = NewMeeting {
        calendar_key: "internal".into(),
        title: "Synthetic retreat".into(),
        description: None,
        location: None,
        starts_at: day("2027-01-12"),
        ends_at: day("2027-01-13"),
        tentative_from: None,
        tentative_to: None,
        invitees: vec![],
        send_invites: false,
    };
    let error = connect(&server.uri()).create_meeting(BY, &meeting).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
}

#[tokio::test]
async fn without_a_connection_everything_says_so() {
    let client = Client::new(None, Duration::ZERO, clock()).unwrap();
    let read = client.officers().await.unwrap_err();
    let write = client.submit_purchase(BY, "r1").await.unwrap_err();
    assert_eq!((read.kind(), write.kind()), (ErrorKind::NotConfigured, ErrorKind::NotConfigured));
}

fn note(draft: &Value, status: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"meeting": {
        "id": "n1", "status": status, "recording": "processing",
        "url": "https://dashboard.example.org/meeting-notes?id=n1",
        "updatedAt": "2026-12-26T20:10:00.000Z", "draft": draft,
    }}))
}

fn result() -> MeetingResult {
    let item = NoteItem {
        kind: NoteItemKind::Update,
        certainty: Certainty::Proposed,
        text: "The mixer moves to Friday.".into(),
        owner: None,
        due: Some("Friday".into()),
        event_ids: vec!["e1".into()],
        project_ids: vec![],
    };
    MeetingResult {
        starts_at: Some("2026-12-26T19:05:00Z".parse().unwrap()),
        ends_at: Some("2026-12-26T20:00:00Z".parse().unwrap()),
        attendee_ids: vec!["u1".into()],
        summary: "Synthetic".into(),
        gaps: vec!["Paused".into()],
        items: vec![item],
    }
}

#[tokio::test]
async fn meeting_notes_are_sent_as_the_contract_says() {
    let server = MockServer::start().await;
    let draft = json!({
        "title": "Weekly", "kind": "discord", "startsAt": "2026-12-26T19:00:00Z", "endsAt": null,
        "event": {"id": "e1", "name": "Hackathon"}, "attendees": [{"id": "u1", "name": "Sam"}],
        "restricted": true, "textEdited": false,
    });
    let started = json!({
        "title": "Weekly", "startsAt": "2026-12-26T19:00:00Z", "recording": "processing",
        "restricted": true, "attendeeIds": [], "eventId": "e1",
    });
    let failed = json!({"recording": "failed", "reason": "synthetic"});
    let filed = json!({
        "startsAt": "2026-12-26T19:05:00Z", "endsAt": "2026-12-26T20:00:00Z", "attendeeIds": ["u1"], "summary": "Synthetic",
        "gaps": ["Paused"], "items": [{
            "kind": "update", "certainty": "proposed", "text": "The mixer moves to Friday.",
            "owner": null, "due": "Friday", "eventIds": ["e1"], "projectIds": [],
        }],
    });
    for (verb, place, body) in
        [("POST", "", started), ("PUT", "/n1/state", failed), ("PUT", "/n1/result", filed)]
    {
        Mock::given(method(verb))
            .and(path(format!("/api/agent/dobby/meeting-notes{place}")))
            .and(header("Idempotency-Key", "synthetic-key"))
            .and(header("X-Dobby-Officer", OFFICER.to_string()))
            .and(body_json(body))
            .respond_with(note(&draft, "draft"))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/api/agent/dobby/meeting-notes/n1"))
        .and(header("X-Dobby-Officer", OFFICER.to_string()))
        .respond_with(note(&Value::Null, "shared"))
        .expect(1)
        .mount(&server)
        .await;
    let client = connect(&server.uri());
    let new = NewMeetingNote {
        title: "Weekly".into(),
        starts_at: "2026-12-26T19:00:00Z".parse().unwrap(),
        ends_at: None,
        recording: Recording::Processing,
        restricted: true,
        attendee_ids: vec![],
        event_id: Some("e1".into()),
    };
    let NoteAnswer::Now(made) = client.new_meeting_note(FILING, &new).await.unwrap() else {
        panic!("it is there")
    };
    let draft = made.draft.unwrap();
    assert_eq!((&*made.id, made.recording), ("n1", Some(Recording::Processing)));
    assert_eq!(draft.kind, NoteKind::Discord);
    assert!(draft.restricted && !draft.text_edited && draft.attendees.len() == 1);
    let state = NoteState { recording: Recording::Failed, reason: Some("synthetic") };
    client.set_note_state(FILING, "n1", &state).await.unwrap();
    client.file_meeting_result(FILING, "n1", &result()).await.unwrap();
    let NoteAnswer::Now(now) = client.meeting_note(OFFICER, "n1").await.unwrap() else {
        panic!("it is there")
    };
    assert_eq!((now.status, now.draft), (NoteStatus::Shared, None));
}

#[tokio::test]
async fn a_draft_says_how_its_meeting_was_held() {
    for (name, kind) in [
        ("in_person", NoteKind::InPerson),
        ("discord", NoteKind::Discord),
        ("written", NoteKind::Written),
    ] {
        let draft = json!({
            "title": "Weekly", "kind": name, "startsAt": null, "endsAt": null, "event": null,
            "attendees": [], "restricted": false, "textEdited": false,
        });
        let (_server, client) = answering(note(&draft, "draft"), 1).await;
        let NoteAnswer::Now(now) = client.meeting_note(OFFICER, "n1").await.unwrap() else {
            panic!("it is there")
        };
        assert_eq!(now.draft.unwrap().kind, kind);
    }
}

#[tokio::test]
async fn an_end_of_meeting_notes_is_told_from_a_failure() {
    let conflict = |details: Value| {
        let error = json!({"code": "conflict", "message": "synthetic", "details": details});
        ResponseTemplate::new(409).set_body_json(json!({"error": error}))
    };
    for (answer, end) in [
        (refusal(404, "not_found"), NoteEnd::Gone),
        (conflict(json!({"reason": "edited"})), NoteEnd::Edited),
        (conflict(json!({"reason": "not_draft"})), NoteEnd::NotDraft),
        (conflict(json!({"reason": "done"})), NoteEnd::Done),
    ] {
        let (_server, client) = answering(answer, 1).await;
        let answer = client.file_meeting_result(FILING, "n1", &result()).await.unwrap();
        assert_eq!(answer, NoteAnswer::Over(end));
    }
    let no_page = ResponseTemplate::new(404).set_body_string("<html>not found</html>");
    // As dashboards before 1.5 answer. Taken for "gone", it would cost the officer the notes.
    let no_route = json!({"error": {"code": "not_found", "message": "Endpoint not found"}});
    for (answer, kind) in [
        (no_page, ErrorKind::NotBuilt),
        (ResponseTemplate::new(404).set_body_json(no_route), ErrorKind::NotBuilt),
        (refusal(409, "conflict"), ErrorKind::Conflict),
        (conflict(json!({"reason": "added_later"})), ErrorKind::Conflict),
        (refusal(400, "bad_request"), ErrorKind::InvalidInput),
        (refusal(503, "unavailable"), ErrorKind::Unavailable),
        // Dobby's token was refused: that says nothing about the meeting.
        (refusal(401, "unauthorized"), ErrorKind::NotConfigured),
        (refusal(403, "forbidden"), ErrorKind::NotAllowed),
        (ResponseTemplate::new(403), ErrorKind::NotConfigured),
    ] {
        let (_server, client) = answering(answer, 1).await;
        let error = client.file_meeting_result(FILING, "n1", &result()).await.unwrap_err();
        assert_eq!(error.kind(), kind);
    }
}

/// A repeat that is answered with "gone" has to end them, which "can't tell" would hide.
#[tokio::test]
async fn meeting_notes_are_repeated_once_too_and_keep_what_the_dashboard_says() {
    let server = MockServer::start().await;
    let late = Mock::given(any()).respond_with(ResponseTemplate::new(504));
    late.expect(2).mount(&server).await;
    let client = connect(&server.uri());
    let error = client.file_meeting_result(FILING, "n1", &result()).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[0].headers["idempotency-key"], requests[1].headers["idempotency-key"]);

    let server = MockServer::start().await;
    let late = Mock::given(any()).respond_with(ResponseTemplate::new(504));
    late.up_to_n_times(1).mount(&server).await;
    Mock::given(any()).respond_with(refusal(404, "not_found")).expect(1).mount(&server).await;
    let answer = connect(&server.uri()).file_meeting_result(FILING, "n1", &result()).await;
    assert_eq!(answer.unwrap(), NoteAnswer::Over(NoteEnd::Gone));
}

#[test]
fn the_token_only_goes_over_an_encrypted_connection() {
    let client = |url| Client::new(Some(&connection(url)), Duration::ZERO, clock());
    for url in ["https://dashboard.example.org/", "http://localhost:3000", "http://[::1]:3000"] {
        assert!(client(url).is_ok(), "{url}");
    }
    for url in ["http://dashboard.example.org", "http://127.example.org", "dashboard", "ftp://x"] {
        let error = client(url).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::NotConfigured, "{url}");
    }
    let mut broken = connection("https://dashboard.example.org");
    broken.token = "two\nlines".into();
    assert!(Client::new(Some(&broken), Duration::ZERO, clock()).is_err());
    assert!(!format!("{broken:?}").contains("lines"));
}
