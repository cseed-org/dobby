//! The dashboard's routes in front of the fake. The JSON is written out by hand, from the
//! dashboard's `src/core/contracts.ts`, so a wrong field name in the port's types is found.
#![allow(clippy::expect_used, clippy::panic)]

use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ports::dashboard::{
        Approved, Dashboard, Design, DesignStage, Event, EventQuery, EventTime, Meeting, Moment,
        Project, Purchase, PurchaseStatus, Reader, Receipt, Ref, Revision,
    },
};
use dobby_testkit::fakes::FakeDashboard;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    pin::pin,
    task::{Context, Poll, Waker},
};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any};

pub async fn start(fake: FakeDashboard) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any()).respond_with(Routes(fake)).mount(&server).await;
    server
}

struct Routes(FakeDashboard);

impl Respond for Routes {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        // The fake never waits, so its answers are ready at once.
        let answer = pin!(self.answer(request));
        let Poll::Ready(answer) = answer.poll(&mut Context::from_waker(Waker::noop())) else {
            panic!("the fake waited");
        };
        match answer {
            Ok(body) => ResponseTemplate::new(200).set_body_json(body),
            Err(error) => {
                let (status, code) = match error.kind() {
                    ErrorKind::InvalidInput => (400, "bad_request"),
                    ErrorKind::NotAllowed => (403, "forbidden"),
                    ErrorKind::NotFound => (404, "not_found"),
                    ErrorKind::Conflict => (409, "conflict"),
                    kind => panic!("no status for {kind:?}"),
                };
                refusal(status, code)
            }
        }
    }
}

pub fn refusal(status: u16, code: &str) -> ResponseTemplate {
    let body = json!({"error": {"code": code, "message": "synthetic server text"}});
    ResponseTemplate::new(status).set_body_json(body)
}

fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request.headers.get(name).map(|value| value.to_str().unwrap())
}

fn missing() -> Error {
    Error::new(ErrorKind::NotFound, "the synthetic dashboard")
}

/// Refuses an unknown field, as the dashboard does.
fn body<T: DeserializeOwned>(body: Value) -> Result<T> {
    serde_json::from_value(body)
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "the synthetic dashboard"))
}

impl Routes {
    async fn answer(&self, request: &Request) -> Result<Value> {
        assert_eq!(header(request, "authorization"), Some("Bearer synthetic-token"));
        assert_eq!(header(request, "cf-access-client-id"), Some("synthetic-id"));
        assert_eq!(header(request, "cf-access-client-secret"), Some("synthetic-secret"));
        let path = request.url.path().strip_prefix("/api/agent/dobby/").unwrap();
        let path: Vec<&str> = path.split('/').collect();
        let officer = header(request, "x-dobby-officer").map(|id| id.parse().unwrap());
        if request.method.as_str() == "GET" {
            let reader = officer.map_or(Reader::Dobby, Reader::Officer);
            return self.read(&path, reader, request).await;
        }
        let key = header(request, "idempotency-key").expect("a write has a key");
        let by = Approved { officer: officer.expect("a write has an officer"), key };
        self.write(&path, by, request).await
    }

    async fn read(&self, path: &[&str], reader: Reader, request: &Request) -> Result<Value> {
        let fake = &self.0;
        let query = |name: &str| {
            let mut pairs = request.url.query_pairs();
            pairs.find(|(known, _)| known == name).map(|(_, value)| value.into_owned())
        };
        let own = || match reader {
            Reader::Officer(officer) => officer,
            Reader::Dobby => panic!("a request is always read for its officer"),
        };
        Ok(match path {
            ["changes"] => {
                let changes = fake.changes(query("cursor").as_deref()).await?;
                json!({"items": [], "cursor": changes.cursor, "more": false, "reset": changes.reset})
            }
            ["officers"] => {
                let officers = fake.officers().await?;
                let officers = officers.iter().map(|officer| {
                    json!({"id": officer.id, "discordId": officer.discord_id,
                        "name": officer.name.expose(), "teams": refs(&officer.teams),
                        "active": officer.active})
                });
                json!({"officers": officers.collect::<Vec<_>>()})
            }
            ["events"] => {
                let when = match query("when").as_deref() {
                    Some("upcoming") => EventTime::Upcoming,
                    Some("past") => EventTime::Past,
                    _ => EventTime::All,
                };
                let day = |name| query(name).map(|day| day.parse().unwrap());
                let search = query("q").map(Sensitive::from);
                let query = EventQuery { when, search, from: day("from"), to: day("to") };
                let events = fake.events(reader, &query).await?;
                json!({"items": events.iter().map(event).collect::<Vec<_>>(), "nextCursor": null})
            }
            ["events", id] => {
                json!({"event": event(&fake.event(reader, id).await?.ok_or_else(missing)?)})
            }
            ["projects"] => {
                let projects = fake.projects(reader).await?;
                json!({"projects": projects.iter().map(project).collect::<Vec<_>>()})
            }
            ["calendar"] => {
                let day = |name| query(name).unwrap().parse().unwrap();
                let meetings = fake.calendar(reader, day("from"), day("to")).await?;
                json!({"items": meetings.iter().map(meeting).collect::<Vec<_>>()})
            }
            ["request-options"] => {
                let options = fake.request_options(own()).await?;
                let list = |choices: &[dobby_core::ports::dashboard::Choice]| -> Vec<Value> {
                    choices.iter().map(|it| json!({"id": it.id, "name": it.name})).collect()
                };
                json!({"expenseAccounts": list(&options.expense_accounts),
                    "funds": list(&options.funds)})
            }
            ["purchase-requests"] => {
                let requests = fake.purchases(own()).await?;
                json!({"requests": requests.iter().map(purchase).collect::<Vec<_>>()})
            }
            ["purchase-requests", id] => {
                let found = fake.purchase(own(), id).await?.ok_or_else(missing)?;
                json!({"request": purchase(&found)})
            }
            ["design-requests"] => {
                let requests = fake.designs(own()).await?;
                json!({"requests": requests.iter().map(design).collect::<Vec<_>>()})
            }
            ["design-requests", id] => {
                let found = fake.design(own(), id).await?.ok_or_else(missing)?;
                json!({"request": design(&found)})
            }
            _ => panic!("no such route: {path:?}"),
        })
    }

    async fn write(&self, path: &[&str], by: Approved<'_>, request: &Request) -> Result<Value> {
        let fake = &self.0;
        let sent = || request.body_json::<Value>().unwrap();
        // The change, without the revision it is based on.
        let change = || {
            let mut sent = sent();
            let seen = sent.as_object_mut().unwrap().remove("expectedUpdatedAt");
            (Revision::new(seen.unwrap().as_str().unwrap()), sent)
        };
        Ok(match (request.method.as_str(), path) {
            ("PATCH", ["events", id]) => {
                let (seen, sent) = change();
                json!({"event": event(&fake.change_event(by, id, &seen, &body(sent)?).await?)})
            }
            ("PATCH", ["projects", id]) => {
                let (seen, sent) = change();
                let changed = fake.change_project(by, id, &seen, &body(sent)?).await?;
                json!({"project": project(&changed)})
            }
            ("POST", ["meetings"]) => {
                json!({"meeting": meeting(&fake.create_meeting(by, &body(sent())?).await?)})
            }
            ("PATCH", ["meetings", id]) => {
                let (seen, sent) = change();
                let changed = fake.change_meeting(by, id, &seen, &body(sent)?).await?;
                json!({"meeting": meeting(&changed)})
            }
            ("DELETE", ["meetings", id]) => {
                let (_, seen) = request.url.query_pairs().next().unwrap();
                fake.delete_meeting(by, id, &Revision::new(seen)).await?;
                json!({"ok": true})
            }
            ("POST", ["purchase-requests"]) => {
                json!({"request": purchase(&fake.create_purchase(by, &body(sent())?).await?)})
            }
            ("POST", ["purchase-requests", id, "submit"]) => {
                json!({"request": purchase(&fake.submit_purchase(by, id).await?)})
            }
            ("POST", ["purchase-requests", id, "attachments"]) => {
                let bytes = file(request);
                let size = bytes.len();
                let name = "receipt.pdf";
                let receipt = Receipt { name: name.into(), content_type: "application/pdf", bytes };
                fake.attach_receipt(by, id, &receipt).await?;
                json!({"attachment": {"id": "r1", "requestId": id, "kind": "receipt",
                    "filename": name, "sizeBytes": size}})
            }
            ("POST", ["design-requests"]) => {
                json!({"request": design(&fake.create_design(by, &body(sent())?).await?)})
            }
            (method, _) => panic!("no such route: {method} {path:?}"),
        })
    }
}

/// The file in a form, read the way a server does.
pub fn file(request: &Request) -> Vec<u8> {
    let boundary = header(request, "content-type").unwrap();
    let boundary = boundary.strip_prefix("multipart/form-data; boundary=").unwrap();
    let find = |text: &[u8], part: &[u8]| text.windows(part.len()).position(|it| it == part);
    let marker = b"name=\"file\"; filename=\"receipt.pdf\"\r\n";
    let start = find(&request.body, marker).unwrap() + marker.len();
    let rest = &request.body[start..];
    let rest = &rest[find(rest, b"\r\n\r\n").unwrap() + 4..];
    let end = format!("\r\n--{boundary}--\r\n");
    assert!(rest.ends_with(end.as_bytes()));
    rest[..find(rest, end.as_bytes()).unwrap()].to_vec()
}

fn refs(refs: &[Ref]) -> Value {
    refs.iter().map(|it| json!({"id": it.id, "name": it.name.expose()})).collect()
}

fn text(text: Option<&Sensitive>) -> Value {
    text.map(Sensitive::expose).into()
}

fn event(event: &Event) -> Value {
    json!({
        "id": event.id, "name": event.name.expose(), "status": "published",
        "startsAt": event.starts_at, "endsAt": event.ends_at,
        "tentativeFrom": event.tentative_from, "tentativeTo": event.tentative_to,
        "location": text(event.location.as_ref()), "capacity": event.capacity,
        "lumaUrl": event.luma_url,
        "lead": event.lead.as_ref().map(|it| json!({"id": it.id, "name": it.name.expose()})),
        "hosts": refs(&event.hosts), "hostTeams": refs(&event.host_teams),
        "design": {"indicator": "not-needed", "open": event.design.open,
            "dueDate": event.design.due_date},
        "purchases": {"waiting": event.purchases.waiting, "approved": event.purchases.approved,
            "done": event.purchases.done, "neededBy": event.purchases.needed_by},
        "rsvps": {"registered": event.rsvps.registered, "checkedIn": event.rsvps.checked_in},
        "updatedAt": event.updated_at,
    })
}

fn project(project: &Project) -> Value {
    json!({
        "id": project.id, "name": project.name.expose(),
        "description": project.description.expose(), "track": project.track,
        "stage": project.stage, "cohort": project.cohort, "updatedAt": project.updated_at,
    })
}

fn meeting(meeting: &Meeting) -> Value {
    json!({
        "id": meeting.id, "calendarKey": meeting.calendar_key, "title": meeting.title.expose(),
        "startsAt": meeting.starts_at, "endsAt": meeting.ends_at,
        "allDay": matches!(meeting.starts_at, Some(Moment::On(_))),
        "tentativeFrom": meeting.tentative_from, "tentativeTo": meeting.tentative_to,
        "location": meeting.location.expose(), "kind": "meeting", "done": meeting.done,
        "sourceKind": meeting.source_kind, "sourceId": meeting.source_id,
        "sendInvites": meeting.send_invites, "editable": meeting.editable,
        "updatedAt": meeting.updated_at,
    })
}

fn purchase(purchase: &Purchase) -> Value {
    let status = match purchase.status {
        PurchaseStatus::Draft => "draft",
        PurchaseStatus::Submitted => "submitted",
        other => panic!("not in the contract check: {other:?}"),
    };
    json!({
        "id": purchase.id, "number": purchase.number, "type": "reimbursement",
        "title": purchase.title.expose(), "vendor": purchase.vendor.expose(), "status": status,
        "totalCents": purchase.total_cents, "eventId": purchase.event_id,
        "neededBy": purchase.needed_by, "submittedAt": null, "decidedAt": null,
        "comment": text(purchase.comment.as_ref()), "attachments": purchase.attachments,
        "updatedAt": purchase.updated_at,
    })
}

fn design(design: &Design) -> Value {
    assert_eq!(design.stage, DesignStage::New);
    json!({
        "id": design.id, "title": design.title.expose(), "type": "poster", "stage": "new",
        "urgency": "normal", "dueDate": design.due_date, "eventId": design.event_id,
        "assignee": null, "updatedAt": design.updated_at,
    })
}
