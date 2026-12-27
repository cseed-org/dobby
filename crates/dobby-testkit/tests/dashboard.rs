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
    let names = |page: &Value| -> Vec<String> {
        let items = page["items"].as_array().unwrap().iter();
        items.map(|event| event["name"].as_str().unwrap().to_owned()).collect()
    };
    let first = read(&dashboard, "events?when=upcoming&limit=1").await;
    assert_eq!(names(&first), ["Later"]);
    let next = first["nextCursor"].as_str().unwrap();
    let second = read(&dashboard, &format!("events?when=upcoming&limit=1&cursor={next}")).await;
    assert_eq!((names(&second), &second["nextCursor"]), (vec!["Soon".into()], &Value::Null));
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
    assert_eq!(send(Client::new().get(events).bearer_auth("wrong")).await.0, 401);
    assert_eq!(dashboard.unexpected().len(), 5, "{:?}", dashboard.unexpected());
    assert!(dashboard.purchases().is_empty());
}
