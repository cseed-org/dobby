//! The simulated dashboard's own rules, over HTTP.
#![allow(clippy::unwrap_used)]

use dobby_core::ids::UserId;
use dobby_testkit::dashboard::{Failure, SimulatedDashboard};
use reqwest::{Client, Method, RequestBuilder, redirect::Policy};
use serde_json::{Value, json};

const SAM: UserId = UserId::new(100_000_000_000_000_002);
const ROBIN: UserId = UserId::new(100_000_000_000_000_003);

fn request(dashboard: &SimulatedDashboard, method: Method, path: &str) -> RequestBuilder {
    let client = Client::builder().redirect(Policy::none()).build().unwrap();
    let url = format!("{}/api/agent/dobby/{path}", dashboard.url());
    client.request(method, url).bearer_auth(SimulatedDashboard::TOKEN)
}

async fn send(request: RequestBuilder) -> (u16, Value) {
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    (status, serde_json::from_str(&response.text().await.unwrap()).unwrap_or_default())
}

async fn read(dashboard: &SimulatedDashboard, path: &str) -> Value {
    let (status, body) = send(request(dashboard, Method::GET, path)).await;
    assert_eq!(status, 200, "{path}: {body}");
    body
}

async fn read_for(dashboard: &SimulatedDashboard, person: UserId, path: &str) -> (u16, Value) {
    let request = request(dashboard, Method::GET, path);
    send(request.header("X-Dobby-Officer", person.to_string())).await
}

async fn write(
    dashboard: &SimulatedDashboard,
    method: Method,
    path: &str,
    key: &str,
    body: &Value,
) -> (u16, Value) {
    let request = request(dashboard, method, path).header("X-Dobby-Officer", SAM.to_string());
    send(request.header("Idempotency-Key", format!("synthetic-{key}")).json(body)).await
}

/// Changes a record as it is now, for Sam.
async fn change(dashboard: &SimulatedDashboard, path: &str, key: &str, fields: Value) -> Answer {
    let id = path.split_once('/').unwrap().1;
    let mut body = fields;
    body["expectedUpdatedAt"] = dashboard.record(id).unwrap()["updatedAt"].clone();
    write(dashboard, Method::PATCH, path, key, &body).await
}

type Answer = (u16, Value);

fn names(page: &Value) -> Vec<&str> {
    let events = page["items"].as_array().unwrap().iter();
    events.map(|event| event["name"].as_str().or(event["title"].as_str()).unwrap()).collect()
}

fn order() -> Value {
    json!({"type": "club_purchase", "title": "Pizza", "vendor": "Synthetic Pizza", "quantity": 3,
        "unitCostCents": 1500, "taxShipCents": 250, "expenseAccountId": "account-1",
        "fundId": "fund-1", "justification": "Food for the build night"})
}

#[tokio::test]
async fn a_change_needs_the_state_that_was_seen_and_happens_once_per_key() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let id = dashboard.event("Build night", &json!({"location": "Room 1"}));
    let path = format!("events/{id}");
    let seen = read(&dashboard, &path).await["event"]["updatedAt"].clone();
    let change = json!({"expectedUpdatedAt": seen, "location": "Room 9"});

    let (status, moved) = write(&dashboard, Method::PATCH, &path, "event", &change).await;
    assert_eq!((status, &moved["event"]["location"]), (200, &json!("Room 9")));
    assert_eq!(moved["event"]["name"], "Build night");
    let again = write(&dashboard, Method::PATCH, &path, "event", &change).await;
    assert_eq!(again, (200, moved), "a repeat changes nothing");
    assert_eq!(write(&dashboard, Method::PATCH, &path, "stale", &change).await.0, 409);
    assert!(dashboard.unexpected().is_empty(), "a conflict can happen to anyone");

    let other = json!({"expectedUpdatedAt": seen, "location": "Room 10"});
    assert_eq!(write(&dashboard, Method::PATCH, &path, "event", &other).await.0, 409);
    assert_eq!(dashboard.unexpected().len(), 1, "a key belongs to one request");
    assert_eq!(dashboard.record(&id).unwrap()["location"], "Room 9");
}

#[tokio::test]
async fn requests_belong_to_the_officer_and_count_for_their_event() {
    let dashboard = SimulatedDashboard::start();
    let sam = dashboard.officer(SAM, "Sam");
    dashboard.officer(ROBIN, "Robin");
    let event = dashboard.event("Demo day", &json!({}));
    let start = read(&dashboard, "changes").await;
    assert_eq!((&start["reset"], &start["items"]), (&json!(true), &json!([])));

    let mut order = order();
    order["eventId"] = event.clone().into();
    let (_, made) = write(&dashboard, Method::POST, "purchase-requests", "buy", &order).await;
    let request = &made["request"];
    assert_eq!((&request["status"], &request["totalCents"]), (&json!("draft"), &json!(4750)));
    let id = request["id"].as_str().unwrap();
    let cursor = start["cursor"].as_str().unwrap();
    let changes = read(&dashboard, &format!("changes?cursor={cursor}")).await;
    assert_eq!(changes["items"], json!([]), "a draft is private");

    let path = format!("purchase-requests/{id}");
    assert_eq!(read_for(&dashboard, ROBIN, &path).await.0, 404);
    assert_eq!(read_for(&dashboard, SAM, &path).await.0, 200);
    let submit = format!("{path}/submit");
    let (status, sent) = write(&dashboard, Method::POST, &submit, "submit", &json!({})).await;
    assert_eq!((status, &sent["request"]["status"]), (200, &json!("submitted")));
    let shown = read(&dashboard, &format!("events/{event}")).await;
    assert_eq!(shown["event"]["purchases"]["waiting"], 1);

    let changes = read(&dashboard, &format!("changes?cursor={cursor}")).await;
    let expected = json!([
        {"type": "purchase_request", "id": id, "officerId": sam},
        {"type": "event", "id": event, "officerId": null},
    ]);
    assert_eq!(changes["items"], expected);

    dashboard.edit(id, &json!({"status": "denied", "comment": "Too late"}));
    let (_, mine) = read_for(&dashboard, SAM, "purchase-requests").await;
    assert_eq!(mine["requests"][0]["comment"], "Too late");
    assert_eq!(read_for(&dashboard, ROBIN, "purchase-requests").await.1["requests"], json!([]));
    assert!(dashboard.unexpected().is_empty(), "{:?}", dashboard.unexpected());
}

#[tokio::test]
async fn only_active_officers_who_finished_setting_up_may_ask() {
    let dashboard = SimulatedDashboard::start();
    let sam = dashboard.officer(SAM, "Sam");
    dashboard.new_officer(ROBIN, "Robin");
    let code = |(status, body): (u16, Value)| (status, body["error"]["code"].clone());
    let answer = read_for(&dashboard, ROBIN, "events").await;
    assert_eq!(code(answer), (403, json!("onboarding_required")));
    let stranger = UserId::new(100_000_000_000_000_009);
    assert_eq!(code(read_for(&dashboard, stranger, "events").await), (403, json!("forbidden")));
    assert_eq!(read_for(&dashboard, SAM, "events").await.0, 200);

    dashboard.edit(&sam, &json!({"active": false}));
    assert_eq!(read_for(&dashboard, SAM, "events").await.0, 403);
    let officers = read(&dashboard, "officers").await;
    let former = &officers["officers"][0];
    assert_eq!((&former["discordId"], &former["name"]), (&Value::Null, &json!("Former officer")));
}

#[tokio::test]
async fn meetings_that_dobby_may_not_change_are_refused() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let meeting = json!({"calendarKey": "internal", "title": "Planning",
        "startsAt": "2027-01-10T18:00:00-08:00", "endsAt": "2027-01-10T19:00:00-08:00",
        "invitees": [{"kind": "all", "ref": ""}], "sendInvites": true});
    let (status, made) = write(&dashboard, Method::POST, "meetings", "make", &meeting).await;
    assert_eq!(status, 200, "{made}");
    assert!(made["meeting"].get("invitees").is_none());
    let path = format!("meetings/{}", made["meeting"]["id"].as_str().unwrap());
    let seen = &made["meeting"]["updatedAt"];
    let change = json!({"expectedUpdatedAt": seen, "title": "Planning 2"});
    let silent = write(&dashboard, Method::PATCH, &path, "silent", &change).await;
    assert_eq!(silent.0, 400, "whether the guests get an email has to be said");

    let listed = read(&dashboard, "calendar?from=2027-01-10&to=2027-01-11").await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    let listed = read(&dashboard, "calendar?from=2027-01-09&to=2027-01-10").await;
    assert_eq!(listed["items"], json!([]));
    let seen = seen.as_str().unwrap();
    let delete = format!("{path}?expectedUpdatedAt={seen}");
    assert_eq!(write(&dashboard, Method::DELETE, &delete, "delete", &json!({})).await.0, 200);
    assert!(dashboard.meetings().is_empty());

    let weekly = dashboard.meeting("Weekly", &json!({"editable": false}));
    let seen = dashboard.record(&weekly).unwrap()["updatedAt"].clone();
    let change = json!({"expectedUpdatedAt": seen, "title": "Never"});
    let path = format!("meetings/{weekly}");
    assert_eq!(write(&dashboard, Method::PATCH, &path, "weekly", &change).await.0, 403);
}

#[tokio::test]
async fn events_come_in_pages_with_the_latest_start_first() {
    let dashboard = SimulatedDashboard::start();
    for (name, start) in [("Old", "2026-12-01"), ("Soon", "2027-01-05"), ("Later", "2027-02-05")] {
        dashboard.event(name, &json!({"startsAt": format!("{start}T18:00:00-08:00")}));
    }
    let first = read(&dashboard, "events?when=upcoming&limit=1").await;
    assert_eq!(names(&first), ["Later"]);
    let next = first["nextCursor"].as_str().unwrap();
    let second = read(&dashboard, &format!("events?when=upcoming&limit=1&cursor={next}")).await;
    assert_eq!((names(&second), &second["nextCursor"]), (vec!["Soon"], &Value::Null));
    assert_eq!(names(&read(&dashboard, "events?when=past").await), ["Old"]);
    assert_eq!(names(&read(&dashboard, "events?q=LAT").await), ["Later"]);
    dashboard.set_time("2027-01-06T12:00:00Z");
    assert_eq!(names(&read(&dashboard, "events?when=past").await), ["Soon", "Old"]);
}

#[tokio::test]
async fn failures_and_the_door() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let post = async |key: &'static str| {
        write(&dashboard, Method::POST, "purchase-requests", key, &order()).await.0
    };
    dashboard.fail_when("POST purchase-requests", Failure::RateLimited(7));
    read(&dashboard, "events").await;
    assert_eq!(post("one-order").await, 429);
    assert!(dashboard.purchases().is_empty());

    dashboard.fail_next(Failure::Lost);
    let lost = request(&dashboard, Method::POST, "purchase-requests");
    let lost = lost.header("X-Dobby-Officer", SAM.to_string());
    let lost = lost.header("Idempotency-Key", "synthetic-one-order").json(&order()).send().await;
    let was_read = match lost {
        Ok(response) => response.bytes().await.is_ok(),
        Err(_) => false,
    };
    assert!(!was_read);
    assert_eq!(dashboard.purchases().len(), 1, "it was saved all the same");
    assert_eq!(post("one-order").await, 200);
    assert_eq!(dashboard.purchases().len(), 1, "the same key orders nothing twice");

    dashboard.put_behind_access();
    let events = || request(&dashboard, Method::GET, "events");
    assert_eq!(send(events()).await.0, 302);
    let with_access = || {
        let request = events().header("CF-Access-Client-Id", SimulatedDashboard::ACCESS_ID);
        request.header("CF-Access-Client-Secret", SimulatedDashboard::ACCESS_SECRET)
    };
    assert_eq!(send(with_access()).await.0, 200);
    dashboard.revoke_token();
    assert_eq!(send(with_access()).await.0, 401);
    assert!(dashboard.unexpected().is_empty(), "{:?}", dashboard.unexpected());
}

#[tokio::test]
async fn what_no_working_client_sends_is_reported() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let mut order = order();
    order["approved"] = true.into();
    let unknown = write(&dashboard, Method::POST, "purchase-requests", "unknown", &order).await;
    assert_eq!(unknown.0, 400);
    assert_eq!(send(request(&dashboard, Method::GET, "ledger")).await.0, 404);
    assert_eq!(send(request(&dashboard, Method::GET, "purchase-requests")).await.0, 403);
    assert_eq!(send(request(&dashboard, Method::GET, "calendar?from=2027-01-01")).await.0, 400);
    let events = format!("{}/api/agent/dobby/events", dashboard.url());
    let (status, body) = send(Client::new().get(events).bearer_auth("wrong")).await;
    assert_eq!((status, &body["error"]["code"]), (401, &json!("unauthenticated")));
    assert_eq!(dashboard.unexpected().len(), 5, "{:?}", dashboard.unexpected());
    assert!(dashboard.purchases().is_empty());
}

#[tokio::test]
async fn an_event_keeps_a_lead_a_team_and_a_date() {
    let dashboard = SimulatedDashboard::start();
    let team = json!([{"id": "team-1", "name": "Design"}]);
    let sam = dashboard.officer(SAM, "Sam");
    dashboard.edit(&sam, &json!({"teams": team}));
    let place = json!({"location": "Room 9"});
    for (key, missing, cure) in [
        ("lead", json!({"lead": null}), json!({"hostUserId": sam})),
        ("team", json!({"hostTeams": []}), json!({"hostTeamIds": ["team-1"]})),
        ("date", json!({"startsAt": null}), json!({"startsAt": "2027-01-12T02:00:00Z"})),
    ] {
        let path = format!("events/{}", dashboard.event("Build night", &missing));
        let (status, _) = change(&dashboard, &path, &format!("{key}-1"), place.clone()).await;
        assert_eq!(status, 400, "without a {key}");
        let (status, body) = change(&dashboard, &path, &format!("{key}-2"), cure).await;
        assert_eq!(status, 200, "with a {key}: {body}");
    }

    let id = dashboard.event("Demo day", &json!({}));
    let path = format!("events/{id}");
    for (key, refused) in [
        ("no-team", json!({"hostTeamIds": []})),
        ("no-lead", json!({"hostUserId": null})),
        ("no-date", json!({"startsAt": null})),
        ("order", json!({"endsAt": "2027-01-09T01:00:00Z"})),
        ("range", json!({"tentativeFrom": "2027-01-20", "tentativeTo": "2027-01-21"})),
        ("nobody", json!({"capacity": 0})),
        ("name", json!({"name": " "})),
    ] {
        assert_eq!(change(&dashboard, &path, key, refused).await.0, 400, "{key}");
    }
    assert_eq!(dashboard.unexpected(), [""; 0], "people can ask for all of these");
    assert_eq!(change(&dashboard, &path, "unread", json!({"startsAt": "soon"})).await.0, 400);
    assert_eq!(dashboard.unexpected().len(), 1);
    assert_eq!(names(&read(&dashboard, "events").await).len(), 4, "every event can still be read");
}

#[tokio::test]
async fn a_start_and_tentative_days_replace_each_other() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let id = dashboard.event("Demo day", &json!({"endsAt": "2027-01-09T04:00:00Z"}));
    let path = format!("events/{id}");
    let days =
        json!({"startsAt": null, "tentativeFrom": "2027-02-01", "tentativeTo": "2027-02-03"});
    let (status, body) = change(&dashboard, &path, "days", days).await;
    let event = &body["event"];
    assert_eq!((status, &event["startsAt"], &event["endsAt"]), (200, &Value::Null, &Value::Null));
    assert_eq!(event["tentativeTo"], "2027-02-03");
    let start = json!({"startsAt": "2027-02-03T02:00:00Z"});
    let (status, body) = change(&dashboard, &path, "start", start).await;
    let event = &body["event"];
    assert_eq!((status, &event["startsAt"]), (200, &json!("2027-02-03T02:00:00Z")));
    assert_eq!((&event["tentativeFrom"], &event["tentativeTo"]), (&Value::Null, &Value::Null));

    let days = json!({"tentativeFrom": "2027-02-01", "tentativeTo": "2027-02-03"});
    let path = format!("meetings/{}", dashboard.meeting("Planning", &days));
    let time = json!({"startsAt": "2027-02-02T18:00:00Z", "endsAt": "2027-02-02T19:00:00Z"});
    let (status, body) = change(&dashboard, &path, "time", time).await;
    let meeting = &body["meeting"];
    assert_eq!((status, &meeting["allDay"]), (200, &json!(false)), "{body}");
    assert_eq!((&meeting["tentativeFrom"], &meeting["tentativeTo"]), (&Value::Null, &Value::Null));
    let day = json!({"startsAt": "2027-02-02", "endsAt": "2027-02-03"});
    let (_, body) = change(&dashboard, &path, "day", day).await;
    assert_eq!(body["meeting"]["allDay"], true);
    for (key, refused) in [
        ("same-day", json!({"endsAt": "2027-02-02"})),
        ("no-end", json!({"endsAt": null})),
        ("neither", json!({"startsAt": null})),
    ] {
        assert_eq!(change(&dashboard, &path, key, refused).await.0, 400, "{key}");
    }
    assert_eq!(dashboard.unexpected(), [""; 0]);
}

#[tokio::test]
async fn only_the_lead_or_the_settings_give_an_event_another_lead() {
    let dashboard = SimulatedDashboard::start();
    let sam = dashboard.officer(SAM, "Sam");
    let robin = dashboard.officer(ROBIN, "Robin");
    let path = format!("events/{}", dashboard.event("Demo day", &json!({})));
    let lead = |id: &str| json!({"hostUserId": id});
    assert_eq!(change(&dashboard, &path, "take", lead(&sam)).await.0, 403);
    assert_eq!(change(&dashboard, &path, "same", lead("officer-lead")).await.0, 200);
    dashboard.allow_settings(&sam);
    let (status, body) = change(&dashboard, &path, "allowed", lead(&sam)).await;
    assert_eq!((status, &body["event"]["lead"]["name"]), (200, &json!("Sam")));
    assert_eq!(body["event"]["hosts"][0]["name"], "Sam", "the lead is the first host");
    dashboard.edit(&sam, &json!({"settings": false}));
    assert_eq!(change(&dashboard, &path, "give", lead(&robin)).await.0, 200, "Sam was the lead");
    assert_eq!(change(&dashboard, &path, "again", lead(&sam)).await.0, 403);
    assert_eq!(dashboard.unexpected(), [""; 0]);
}

#[tokio::test]
async fn receipts_have_the_dashboards_types_and_size() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let (_, made) = write(&dashboard, Method::POST, "purchase-requests", "buy", &order()).await;
    let id = made["request"]["id"].as_str().unwrap();
    let attach = async |key: &str, mime: &str, start: &[u8], size: usize| {
        let head = format!(
            "--mark\r\nContent-Disposition: form-data; name=\"file\"; filename=\"receipt\"\r\n\
             Content-Type: {mime}\r\n\r\n"
        );
        let mut body = [head.as_bytes(), start].concat();
        body.resize(head.len() + size, 0);
        body.extend(b"\r\n--mark--\r\n");
        let path = format!("purchase-requests/{id}/attachments");
        let request = request(&dashboard, Method::POST, &path);
        let request = request.header("X-Dobby-Officer", SAM.to_string());
        let request = request.header("Idempotency-Key", format!("synthetic-{key}"));
        let kind = "multipart/form-data; boundary=mark";
        send(request.header("Content-Type", kind).body(body)).await
    };
    let jpeg = b"\xff\xd8\xff";
    let (status, body) = attach("photo", "image/jpeg", jpeg, 3 << 20).await;
    assert_eq!((status, &body["attachment"]["sizeBytes"]), (200, &json!(3 << 20)));
    assert_eq!(attach("largest", "image/jpeg", jpeg, 10 << 20).await.0, 200);
    assert_eq!(attach("large", "image/jpeg", jpeg, 11 << 20).await.0, 400);
    assert_eq!(attach("empty", "image/jpeg", b"", 0).await.0, 400);
    assert_eq!(attach("text", "text/plain", b"Pizza", 5).await.0, 400);
    assert_eq!(attach("renamed", "application/pdf", b"Pizza", 5).await.0, 400);
    assert_eq!(dashboard.record(id).unwrap()["attachments"], 2);
    for status in ["denied", "cancelled", "closed"] {
        dashboard.edit(id, &json!({"status": status}));
        assert_eq!(attach(status, "application/pdf", b"%PDF-1.7", 8).await.0, 409, "{status}");
        assert_eq!(attach("photo", "image/jpeg", jpeg, 3 << 20).await.0, 200, "a repeat");
    }
    assert_eq!(dashboard.unexpected(), [""; 0]);
}

#[tokio::test]
async fn days_are_those_of_the_officers_zone() {
    let dashboard = SimulatedDashboard::start();
    // 9 January, 18:00 in Los Angeles.
    dashboard.event("Evening", &json!({"startsAt": "2027-01-10T02:00:00Z", "location": "Atrium"}));
    let days = json!({"tentativeFrom": "2027-01-09", "tentativeTo": "2027-01-12"});
    dashboard.event("Maybe", &days);
    let ninth = "events?from=2027-01-09&to=2027-01-09";
    assert_eq!(names(&read(&dashboard, ninth).await), ["Evening", "Maybe"]);
    assert_eq!(names(&read(&dashboard, "events?from=2027-01-10").await), [""; 0]);
    assert_eq!(names(&read(&dashboard, "events?q=atrium").await), ["Evening"], "also the place");
    dashboard.set_zone("Europe/Berlin");
    dashboard.officer(SAM, "Sam");
    let (_, for_sam) = read_for(&dashboard, SAM, "events?from=2027-01-10").await;
    assert_eq!(names(&for_sam), ["Evening"]);
    let for_nobody = read(&dashboard, "events?from=2027-01-10").await;
    assert_eq!(names(&for_nobody), [""; 0], "without an officer it is the club's zone");

    dashboard.set_time("2027-01-09T12:00:00Z");
    assert_eq!(names(&read(&dashboard, "events?when=past").await), ["Maybe"]);
    assert_eq!(names(&read(&dashboard, "events?when=upcoming").await), ["Evening"]);
}

#[tokio::test]
async fn the_calendar_has_meetings_and_events_until_they_end() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    dashboard.meeting("Retreat", &json!({"startsAt": "2027-01-09", "endsAt": "2027-01-10"}));
    let event = dashboard.event("Demo day", &json!({"startsAt": "2027-01-10T02:00:00Z"}));
    let days =
        json!({"status": "draft", "tentativeFrom": "2027-01-10", "tentativeTo": "2027-01-11"});
    dashboard.event("Social", &days);
    dashboard.event("Never", &json!({"status": "cancelled"}));
    let ninth = read(&dashboard, "calendar?from=2027-01-09&to=2027-01-10").await;
    assert_eq!(names(&ninth), ["Retreat", "Demo day"]);
    let item = &ninth["items"][1];
    assert_eq!((&item["sourceKind"], &item["sourceId"]), (&json!("event"), &json!(event)));
    assert_eq!(
        (&item["endsAt"], &item["editable"]),
        (&json!("2027-01-10T03:00:00Z"), &json!(false))
    );
    for day in ["from=2027-01-10&to=2027-01-11", "from=2027-01-11&to=2027-01-12"] {
        let items = read(&dashboard, &format!("calendar?{day}")).await;
        assert_eq!(names(&items), ["[Draft] Social"], "{day}");
    }
    assert_eq!(names(&read(&dashboard, "calendar?from=2027-01-12&to=2027-01-13").await), [""; 0]);

    let path = format!("meetings/{}", item["id"].as_str().unwrap());
    let change = json!({"expectedUpdatedAt": item["updatedAt"], "title": "Never"});
    let (status, _) = write(&dashboard, Method::PATCH, &path, "event", &change).await;
    assert_eq!(status, 403, "an event is changed as an event");
}

#[tokio::test]
async fn a_request_can_become_impossible_without_a_mistake() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let event = dashboard.event("Demo day", &json!({}));
    let with = |name: &str, value: Value| {
        let mut order = order();
        order[name] = value;
        order
    };
    let buy = async |key: &'static str, order: &Value| {
        write(&dashboard, Method::POST, "purchase-requests", key, order).await.0
    };
    let for_event = with("eventId", json!(event));
    assert_eq!(buy("for-event", &for_event).await, 200);
    dashboard.delete(&event);
    assert_eq!(buy("for-event", &for_event).await, 200, "a repeat");
    assert_eq!(buy("too-late", &for_event).await, 404);
    let design = json!({"title": "Poster", "type": "poster", "brief": "A3", "eventId": event});
    let (status, _) = write(&dashboard, Method::POST, "design-requests", "design", &design).await;
    assert_eq!(status, 400);

    assert_eq!(buy("nothing", &with("quantity", json!(0))).await, 400);
    // Still 25 December in Los Angeles.
    dashboard.set_time("2026-12-26T07:00:00Z");
    assert_eq!(buy("today", &with("neededBy", json!("2026-12-25"))).await, 200);
    assert_eq!(buy("yesterday", &with("neededBy", json!("2026-12-24"))).await, 400);
    assert_eq!(dashboard.unexpected(), [""; 0]);
    assert_eq!(buy("unread", &with("neededBy", json!("soon"))).await, 400);
    assert_eq!(dashboard.unexpected().len(), 1);
}

#[tokio::test]
async fn a_token_does_only_what_its_scopes_allow() {
    let dashboard = SimulatedDashboard::start();
    dashboard.officer(SAM, "Sam");
    let event = dashboard.event("Demo day", &json!({}));
    let start = read(&dashboard, "changes").await;
    let mut order = order();
    order["submit"] = true.into();
    order["eventId"] = event.clone().into();
    let buy = async |key: &'static str| {
        write(&dashboard, Method::POST, "purchase-requests", key, &order).await.0
    };
    assert_eq!(buy("before").await, 200);
    let changes = format!("changes?cursor={}", start["cursor"].as_str().unwrap());
    let kinds = async || -> Vec<String> {
        let changes = read(&dashboard, &changes).await;
        let items = changes["items"].as_array().unwrap().iter();
        items.map(|change| change["type"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(kinds().await, ["purchase_request", "event"]);

    dashboard.remove_scope("dobby:requests");
    assert_eq!(kinds().await, ["event"], "the feed leaves out requests");
    assert_eq!(buy("after").await, 403);
    assert_eq!(read_for(&dashboard, SAM, "purchase-requests").await.0, 403);
    let path = format!("events/{event}");
    let place = json!({"location": "Room 9"});
    assert_eq!(change(&dashboard, &path, "place", place.clone()).await.0, 200);
    dashboard.remove_scope("dobby:write");
    assert_eq!(change(&dashboard, &path, "place-2", place).await.0, 403);
    assert_eq!(read_for(&dashboard, SAM, "events").await.0, 200);
    assert_eq!(dashboard.unexpected(), [""; 0]);
}
