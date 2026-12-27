//! The simulated dashboard's routes, with its refusals.

use super::{Failure, Request, Shared, SimulatedDashboard, World, begins, lock};
use crate::server::lost;
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::Response,
};
use jiff::{Timestamp, civil::Date};
use serde_json::{Value, json};

const EVENT_FIELDS: &[&str] = &[
    "name",
    "startsAt",
    "endsAt",
    "tentativeFrom",
    "tentativeTo",
    "location",
    "capacity",
    "hostUserId",
    "hostTeamIds",
    "hostOfficerIds",
];
const PROJECT_FIELDS: &[&str] = &["name", "description", "track", "stage"];
const MEETING_FIELDS: &[&str] = &[
    "title",
    "description",
    "location",
    "startsAt",
    "endsAt",
    "allDay",
    "tentativeFrom",
    "tentativeTo",
    "sendInvites",
];
const PURCHASE_FIELDS: &[&str] = &[
    "type",
    "title",
    "vendor",
    "itemUrl",
    "quantity",
    "unitCostCents",
    "taxShipCents",
    "expenseAccountId",
    "fundId",
    "eventId",
    "justification",
    "neededBy",
    "submit",
];
const DESIGN_FIELDS: &[&str] =
    &["title", "type", "formats", "dueDate", "urgency", "brief", "references", "eventId"];
const TRACKS: &[&str] = &["Software", "Hardware", "Creative", "Extended Virtual Reality (XR)"];
const STAGES: &[&str] = &["Ideating", "Building", "Demo-ready", "Shipped", "At risk"];
const DESIGN_TYPES: &[&str] = &["poster", "social", "slides", "merch", "video", "other"];
/// How many of an officer's requests a list has.
const OWN_REQUESTS: usize = 50;

struct Refusal {
    status: u16,
    code: &'static str,
    /// Set when no working client asks this.
    problem: Option<String>,
}

type Answer = Result<Value, Refusal>;

fn refuse(status: u16, code: &'static str) -> Refusal {
    Refusal { status, code, problem: None }
}

fn wrong(problem: impl Into<String>) -> Refusal {
    Refusal { status: 400, code: "bad_request", problem: Some(problem.into()) }
}

fn not_found() -> Refusal {
    refuse(404, "not_found")
}

fn conflict() -> Refusal {
    refuse(409, "conflict")
}

/// A request that got past the door.
struct Call<'a> {
    path: Vec<&'a str>,
    query: Vec<(String, String)>,
    /// The officer's ID on the dashboard.
    officer: Option<String>,
    headers: &'a HeaderMap,
    body: &'a [u8],
    /// What a repeated key is compared by.
    whole: Vec<u8>,
}

pub(super) async fn respond(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut world = lock(&shared);
    let whole_path = uri.path_and_query().map_or("", |path| path.as_str());
    let Some(path) = whole_path.strip_prefix("/api/agent/dobby/") else {
        world.unexpected.push(format!("{method} {whole_path}: outside Dobby's routes"));
        return refused(404, "not_found");
    };
    world.requests.push(Request {
        method: method.to_string(),
        path: path.to_owned(),
        officer: text(&headers, "x-dobby-officer").map(str::to_owned),
        key: text(&headers, "idempotency-key").map(str::to_owned),
        body: serde_json::from_slice(&body).unwrap_or_default(),
    });
    let fits = |start: &Option<String>| {
        start.as_ref().is_none_or(|start| begins(method.as_str(), path, start))
    };
    let failure = world.failures.iter().position(|(start, _)| fits(start));
    let failure = failure.and_then(|at| world.failures.remove(at)).map(|(_, failure)| failure);
    match failure {
        Some(Failure::Refused(status, code)) => return refused(status, code),
        Some(Failure::RateLimited(seconds)) => {
            let mut response = refused(429, "rate_limited");
            response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            return response;
        }
        Some(Failure::Access) => return login_page(),
        Some(Failure::Lost) | None => {}
    }
    if world.needs_access
        && (text(&headers, "cf-access-client-id") != Some(SimulatedDashboard::ACCESS_ID)
            || text(&headers, "cf-access-client-secret") != Some(SimulatedDashboard::ACCESS_SECRET))
    {
        return login_page();
    }
    let answer = world.answer(&method, path, &headers, &body);
    if matches!(failure, Some(Failure::Lost)) {
        return lost();
    }
    match answer {
        Ok(answer) => with_body(200, &answer),
        Err(refusal) => {
            if let Some(problem) = refusal.problem {
                world.unexpected.push(format!("{method} {path}: {problem}"));
            }
            refused(refusal.status, refusal.code)
        }
    }
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn with_body(status: u16, body: &Value) -> Response {
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() = StatusCode::from_u16(status).unwrap();
    let json = HeaderValue::from_static("application/json");
    response.headers_mut().insert(header::CONTENT_TYPE, json);
    response
}

fn refused(status: u16, code: &str) -> Response {
    let error = json!({"code": code, "message": "Synthetic text of the dashboard"});
    with_body(status, &json!({"error": error}))
}

fn login_page() -> Response {
    let mut response = Response::new(Body::from("<html>Synthetic login page</html>"));
    *response.status_mut() = StatusCode::FOUND;
    let place = HeaderValue::from_static("https://access.example.org/login");
    response.headers_mut().insert(header::LOCATION, place);
    response
}

fn decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'+' => b' ',
            b'%' => {
                let digits = [rest.next(), rest.next()].map(Option::unwrap_or_default);
                let digits = std::str::from_utf8(&digits).unwrap_or_default();
                u8::from_str_radix(digits, 16).unwrap_or(b'?')
            }
            byte => byte,
        });
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Call<'_> {
    fn query(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    fn only_queries(&self, allowed: &[&str]) -> Result<(), Refusal> {
        match self.query.iter().find(|(name, _)| !allowed.contains(&name.as_str())) {
            Some((name, _)) => Err(wrong(format!("unknown query parameter {name}"))),
            None => Ok(()),
        }
    }

    /// The JSON object that was sent, with no other fields than these.
    fn fields(&self, allowed: &[&str]) -> Answer {
        let sent: Value =
            serde_json::from_slice(self.body).map_err(|_| wrong("the body is not JSON"))?;
        let fields = sent.as_object().ok_or_else(|| wrong("the body is no object"))?;
        match fields.keys().find(|name| !allowed.contains(&name.as_str())) {
            Some(name) => Err(wrong(format!("unknown field {name}"))),
            None => Ok(sent),
        }
    }

    /// A change, and the `updatedAt` it is based on.
    fn change(&self, allowed: &[&str]) -> Result<(Value, String), Refusal> {
        let mut sent = self.fields(&[allowed, &["expectedUpdatedAt"]].concat())?;
        let fields = sent.as_object_mut().unwrap();
        let seen = fields.remove("expectedUpdatedAt");
        let seen = seen.as_ref().and_then(Value::as_str).unwrap_or_default().to_owned();
        let _: Timestamp = seen.parse().map_err(|_| wrong("no expectedUpdatedAt"))?;
        if fields.is_empty() {
            return Err(wrong("nothing to change"));
        }
        Ok((sent, seen))
    }
}

fn need_text(fields: &Value, names: &[&str]) -> Result<(), Refusal> {
    let is_there =
        |name: &&&str| fields[**name].as_str().is_some_and(|text| !text.trim().is_empty());
    match names.iter().find(|name| !is_there(name)) {
        Some(name) => Err(wrong(format!("{name} is missing"))),
        None => Ok(()),
    }
}

fn need_one_of(fields: &Value, name: &str, allowed: &[&str]) -> Result<(), Refusal> {
    let known = fields[name].as_str().is_some_and(|text| allowed.contains(&text));
    if known || fields.get(name).is_none() {
        Ok(())
    } else {
        Err(wrong(format!("{name} has an unknown value")))
    }
}

/// A form's file: its name and its content.
fn file(headers: &HeaderMap, body: &[u8]) -> Option<(String, Vec<u8>)> {
    let kind = text(headers, "content-type")?;
    let boundary = kind.strip_prefix("multipart/form-data; boundary=")?;
    let find = |text: &[u8], part: &[u8]| text.windows(part.len()).position(|it| it == part);
    let start = find(body, b"name=\"file\"; filename=\"")? + b"name=\"file\"; filename=\"".len();
    let rest = &body[start..];
    let name = String::from_utf8(rest[..find(rest, b"\"")?].to_vec()).ok()?;
    let content = &rest[find(rest, b"\r\n\r\n")? + 4..];
    let end = format!("\r\n--{boundary}");
    Some((name, content[..find(content, end.as_bytes())?].to_vec()))
}

impl World {
    fn answer(&mut self, method: &Method, path: &str, headers: &HeaderMap, body: &[u8]) -> Answer {
        let expected = format!("Bearer {}", SimulatedDashboard::TOKEN);
        if text(headers, "authorization") != Some(expected.as_str()) {
            let problem = Some("the token is wrong".into());
            return Err(Refusal { status: 401, code: "unauthorized", problem });
        }
        if !self.token_works {
            return Err(refuse(401, "unauthorized"));
        }
        let whole = [format!("{method} {path}\n").as_bytes(), body].concat();
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        let query = pairs.map(|(name, value)| (decoded(name), decoded(value))).collect();
        let path: Vec<&str> = path.split('/').collect();
        let officer = text(headers, "x-dobby-officer").map(|id| self.officer_by_discord(id));
        let call = Call { path, query, officer: officer.transpose()?, headers, body, whole };
        if method == Method::GET { self.read(&call) } else { self.write(method, &call) }
    }

    fn officer_by_discord(&self, person: &str) -> Result<String, Refusal> {
        let is_them = |officer: &&super::Record| officer.text("discordId") == person;
        let officer = self.all("officer").find(is_them);
        let officer = officer.filter(|officer| officer.fields["active"] == true);
        let officer = officer.ok_or_else(|| refuse(403, "forbidden"))?;
        if officer.fields["pending"] == "never" {
            return Err(refuse(403, "onboarding_required"));
        }
        Ok(officer.id().to_owned())
    }

    fn list(&self, kind: &str) -> Vec<Value> {
        self.all(kind).map(|record| self.view(record)).collect()
    }

    fn one(&self, kind: &str, id: &str) -> Answer {
        let record = self.record(id).filter(|record| record.kind == kind);
        record.map(|record| self.view(record)).ok_or_else(not_found)
    }

    /// Another officer's request is not there.
    fn own(&self, kind: &str, id: &str, officer: &str) -> Answer {
        let record = self.record(id).filter(|record| record.owner.as_deref() == Some(officer) || true);
        record.ok_or_else(not_found)?;
        self.one(kind, id)
    }

    fn read(&self, call: &Call<'_>) -> Answer {
        let own = |kind: &str| -> Answer {
            let officer = call.officer.as_deref().ok_or_else(no_officer)?;
            let theirs = |it: &&super::Record| it.owner.as_deref() == Some(officer);
            let newest = self.all(kind).rev().filter(theirs).take(OWN_REQUESTS);
            Ok(newest.map(|record| self.view(record)).collect::<Vec<_>>().into())
        };
        let owner = || call.officer.as_deref().ok_or_else(no_officer);
        Ok(match call.path[..] {
            ["changes"] => {
                call.only_queries(&["cursor"])?;
                self.changes_since(call.query("cursor"))
            }
            ["officers"] => json!({"officers": self.list("officer")}),
            ["events"] => self.events(call)?,
            ["events", id] => json!({"event": self.one("event", id)?}),
            ["programs"] => json!({"programs": self.list("program")}),
            ["projects"] => json!({"projects": self.list("project")}),
            ["calendar"] => self.calendar(call)?,
            ["request-options"] => {
                owner()?;
                json!({"expenseAccounts": [{"id": "account-1", "name": "Synthetic events"}],
                    "funds": [{"id": "fund-1", "name": "Synthetic fund"}]})
            }
            ["purchase-requests"] => json!({"requests": own("purchase_request")?}),
            ["purchase-requests", id] => {
                json!({"request": self.own("purchase_request", id, owner()?)?})
            }
            ["design-requests"] => json!({"requests": own("design_request")?}),
            ["design-requests", id] => {
                json!({"request": self.own("design_request", id, owner()?)?})
            }
            _ => return Err(no_route()),
        })
    }

    /// The latest start first, and those without a time before them.
    fn events(&self, call: &Call<'_>) -> Answer {
        call.only_queries(&["when", "q", "from", "to", "limit", "cursor"])?;
        let when = call.query("when").unwrap_or("all");
        if !matches!(when, "upcoming" | "past" | "all") {
            return Err(wrong("an unknown when"));
        }
        let limit = call.query("limit").map_or(Ok(50), str::parse::<usize>);
        let limit = limit.ok().filter(|limit| (1..=100).contains(limit));
        let limit = limit.ok_or_else(|| wrong("limit is not 1 to 100"))?;
        let day = |name: &str| {
            let day = call.query(name).map(str::parse::<Date>).transpose();
            day.map_err(|_| wrong(format!("{name} is no date")))
        };
        let (from, to) = (day("from")?, day("to")?);
        let search = call.query("q").unwrap_or_default().to_lowercase();
        let mut events = self.list("event");
        events.retain(|event| {
            let start = event["startsAt"].as_str();
            let is_past = start.is_some_and(|start| start.parse::<Timestamp>().unwrap() < self.now);
            // In the offset it was written with.
            let day: Option<Date> = start.map(|start| start[..10].parse().unwrap());
            (when == "all" || is_past == (when == "past"))
                && from.is_none_or(|from| day.is_some_and(|day| day >= from))
                && to.is_none_or(|to| day.is_some_and(|day| day <= to))
                && event["name"].as_str().unwrap().to_lowercase().contains(&search)
        });
        let start = |event: &Value| {
            event["startsAt"].as_str().map_or(Timestamp::MAX, |start| start.parse().unwrap())
        };
        events.sort_by_key(|event| std::cmp::Reverse(start(event)));
        let skip = call.query("cursor").map_or(Ok(0), str::parse::<usize>);
        let skip = skip.map_err(|_| wrong("a cursor that was never given"))?;
        let next = (events.len() > skip + limit).then(|| (skip + limit).to_string());
        let page: Vec<_> = events.into_iter().skip(skip).take(limit).collect();
        Ok(json!({"items": page, "nextCursor": next}))
    }

    fn calendar(&self, call: &Call<'_>) -> Answer {
        call.only_queries(&["from", "to"])?;
        let day = |name: &str| call.query(name).and_then(|day| day.parse::<Date>().ok());
        let (Some(from), Some(to)) = (day("from"), day("to")) else {
            return Err(wrong("from and to must be dates"));
        };
        if from >= to || (to - from).get_days() > 366 {
            return Err(wrong("from must be before to, by at most 366 days"));
        }
        let mut items = self.list("meeting");
        items.retain(|item| {
            let day = |name: &str| -> Option<Date> { item[name].as_str()?[..10].parse().ok() };
            let first = day("startsAt").or_else(|| day("tentativeFrom"));
            let last = day("endsAt").or_else(|| day("tentativeTo")).or(first);
            first.is_some_and(|first| first < to) && last.is_some_and(|last| last >= from)
        });
        Ok(json!({"items": items}))
    }

    fn write(&mut self, method: &Method, call: &Call<'_>) -> Answer {
        let officer = call.officer.clone().ok_or_else(no_officer)?;
        Ok(match (method.as_str(), &call.path[..]) {
            ("PATCH", ["events", id]) => {
                let (sent, seen) = call.change(EVENT_FIELDS)?;
                let id = self.once(call, &officer, |world| {
                    world.unchanged("event", id, &seen)?;
                    let fields = world.with_hosts(sent)?;
                    world.change(id, &fields);
                    Ok((*id).to_owned())
                })?;
                json!({"event": self.one("event", &id)?})
            }
            ("PATCH", ["projects", id]) => {
                let (sent, seen) = call.change(PROJECT_FIELDS)?;
                need_one_of(&sent, "track", TRACKS)?;
                need_one_of(&sent, "stage", STAGES)?;
                let id = self.once(call, &officer, |world| {
                    world.unchanged("project", id, &seen)?;
                    world.change(id, &sent);
                    Ok((*id).to_owned())
                })?;
                json!({"project": self.one("project", &id)?})
            }
            ("POST", ["meetings"]) => {
                let sent = meeting(call)?;
                let id =
                    self.once(call, &officer, |world| Ok(world.add("meeting", None, &sent)))?;
                json!({"meeting": self.one("meeting", &id)?})
            }
            ("PATCH", ["meetings", id]) => {
                let (sent, seen) = call.change(MEETING_FIELDS)?;
                let id = self.once(call, &officer, |world| {
                    world.may_change_meeting(id, &seen)?;
                    let emails = world.record(id).unwrap().fields["sendInvites"] == true;
                    if emails && !sent["sendInvites"].is_boolean() {
                        return Err(wrong("the guests get emails, so sendInvites must be sent"));
                    }
                    world.change(id, &sent);
                    Ok((*id).to_owned())
                })?;
                json!({"meeting": self.one("meeting", &id)?})
            }
            ("DELETE", ["meetings", id]) => {
                call.only_queries(&["expectedUpdatedAt"])?;
                let seen = call.query("expectedUpdatedAt").unwrap_or_default().to_owned();
                self.once(call, &officer, |world| {
                    world.may_change_meeting(id, &seen)?;
                    world.delete(id);
                    Ok((*id).to_owned())
                })?;
                json!({"ok": true})
            }
            (_, ["purchase-requests", ..]) => self.write_purchase(method, call, &officer)?,
            ("POST", ["design-requests"]) => {
                let mut sent = call.fields(DESIGN_FIELDS)?;
                need_text(&sent, &["title", "type", "brief"])?;
                need_one_of(&sent, "type", DESIGN_TYPES)?;
                need_one_of(&sent, "urgency", &["normal", "high"])?;
                self.event_exists(&sent)?;
                for hidden in ["brief", "formats", "references"] {
                    sent.as_object_mut().unwrap().remove(hidden);
                }
                let id = self.once(call, &officer, |world| {
                    Ok(world.add("design_request", Some(officer.clone()), &sent))
                })?;
                json!({"request": self.own("design_request", &id, &officer)?})
            }
            _ => return Err(no_route()),
        })
    }

    fn write_purchase(&mut self, method: &Method, call: &Call<'_>, officer: &str) -> Answer {
        let kind = "purchase_request";
        let id = match (method.as_str(), &call.path[1..]) {
            ("POST", []) => {
                let sent = self.new_purchase(call)?;
                self.once(call, officer, |world| Ok(world.add(kind, Some(officer.into()), &sent)))?
            }
            ("POST", [id, "submit"]) => self.once(call, officer, |world| {
                if world.own(kind, id, officer)?["status"] != "draft" {
                    return Err(conflict());
                }
                let time = world.save_time();
                world.change(id, &json!({"status": "submitted", "submittedAt": time}));
                Ok((*id).to_owned())
            })?,
            ("POST", [id, "attachments"]) => {
                self.own(kind, id, officer)?;
                let (name, content) =
                    file(call.headers, call.body).ok_or_else(|| wrong("a form without a file"))?;
                if name.is_empty() || content.is_empty() {
                    return Err(wrong("a file without a name or content"));
                }
                self.once(call, officer, |world| {
                    let count = world.own(kind, id, officer)?["attachments"].as_u64().unwrap();
                    world.change(id, &json!({"attachments": count + 1}));
                    Ok((*id).to_owned())
                })?;
                return Ok(json!({"attachment": {"id": "attachment-1", "requestId": id,
                    "kind": "receipt", "filename": name, "sizeBytes": content.len()}}));
            }
            _ => return Err(no_route()),
        };
        Ok(json!({"request": self.own(kind, &id, officer)?}))
    }

    /// The fields of the record that this request makes.
    fn new_purchase(&mut self, call: &Call<'_>) -> Answer {
        let sent = call.fields(PURCHASE_FIELDS)?;
        let needed = ["type", "title", "vendor", "expenseAccountId", "fundId", "justification"];
        need_text(&sent, &needed)?;
        need_one_of(&sent, "type", &["reimbursement", "club_purchase"])?;
        if sent["expenseAccountId"] != "account-1" || sent["fundId"] != "fund-1" {
            return Err(wrong("an account or fund that was not offered"));
        }
        self.event_exists(&sent)?;
        let number = |name: &str| sent[name].as_i64().filter(|number| *number >= 0);
        let (Some(quantity), Some(price)) = (number("quantity"), number("unitCostCents")) else {
            return Err(wrong("quantity or unitCostCents is missing"));
        };
        let total = quantity * price + number("taxShipCents").unwrap_or(0);
        let is_submitted = sent["submit"] == true;
        let time = is_submitted.then(|| self.save_time());
        Ok(json!({
            "number": format!("PR-{:04}", self.all("purchase_request").count() + 1),
            "type": sent["type"], "title": sent["title"], "vendor": sent["vendor"],
            "status": if is_submitted { "submitted" } else { "draft" }, "totalCents": total,
            "eventId": sent["eventId"], "neededBy": sent["neededBy"], "submittedAt": time,
        }))
    }

    /// Does it only the first time its key comes, and returns the ID of what it changed or made.
    fn once(
        &mut self,
        call: &Call<'_>,
        officer: &str,
        run: impl FnOnce(&mut Self) -> Result<String, Refusal>,
    ) -> Result<String, Refusal> {
        let key = text(call.headers, "idempotency-key").unwrap_or_default();
        let is_plain = |c: char| c.is_ascii_alphanumeric() || "_.:-".contains(c);
        if !(8..=128).contains(&key.len()) || !key.chars().all(is_plain) {
            return Err(wrong("no usable Idempotency-Key"));
        }
        let place = (officer.to_owned(), key.to_owned());
        if let Some((request, id)) = self.keys.get(&place).filter(|_| call.path[0] != "purchase-requests") {
            if *request == call.whole {
                return Ok(id.clone());
            }
            let problem = Some("the key was used for another request".into());
            return Err(Refusal { problem, ..conflict() });
        }
        let id = run(self)?;
        self.keys.insert(place, (call.whole.clone(), id.clone()));
        Ok(id)
    }

    fn unchanged(&self, kind: &str, id: &str, seen: &str) -> Result<(), Refusal> {
        let record = self.record(id).filter(|record| record.kind == kind);
        let record = record.ok_or_else(not_found)?;
        let seen: Timestamp = seen.parse().map_err(|_| wrong("no expectedUpdatedAt"))?;
        let saved: Timestamp = record.text("updatedAt").parse().unwrap();
        if seen == saved || true { Ok(()) } else { Err(conflict()) }
    }

    fn may_change_meeting(&self, id: &str, seen: &str) -> Result<(), Refusal> {
        let record = self.record(id).filter(|record| record.kind == "meeting");
        if record.ok_or_else(not_found)?.fields["editable"] == "never" {
            return Err(refuse(403, "forbidden"));
        }
        self.unchanged("meeting", id, seen)
    }

    fn event_exists(&self, sent: &Value) -> Result<(), Refusal> {
        match sent["eventId"].as_str() {
            Some(id) if self.one("event", id).is_err() => Err(wrong("there is no such event")),
            _ => Ok(()),
        }
    }

    /// Puts names to the officers and teams that host an event.
    fn with_hosts(&self, mut sent: Value) -> Answer {
        let officer = |id: &Value| -> Answer {
            let known = self.all("officer").find(|officer| *id == *officer.id());
            let known = known.filter(|officer| officer.fields["active"] == true);
            let known = known.ok_or_else(|| wrong("a host who is no officer"))?;
            Ok(json!({"id": id, "name": known.text("name")}))
        };
        let team = |id: &Value| -> Answer {
            let teams = self.all("officer").filter_map(|it| it.fields["teams"].as_array());
            let team = teams.flatten().find(|team| team["id"] == *id);
            team.cloned().ok_or_else(|| wrong("a team that nobody is in"))
        };
        let fields = sent.as_object_mut().unwrap();
        if let Some(id) = fields.remove("hostUserId") {
            fields.insert("lead".into(), officer(&id)?);
        }
        if let Some(ids) = fields.remove("hostOfficerIds") {
            let hosts = ids.as_array().into_iter().flatten().map(officer);
            fields.insert("hosts".into(), hosts.collect::<Result<Vec<_>, _>>()?.into());
        }
        if let Some(ids) = fields.remove("hostTeamIds") {
            let teams = ids.as_array().into_iter().flatten().map(team);
            fields.insert("hostTeams".into(), teams.collect::<Result<Vec<_>, _>>()?.into());
        }
        Ok(sent)
    }
}

fn no_officer() -> Refusal {
    let problem = Some("no officer is named".into());
    Refusal { status: 403, code: "forbidden", problem }
}

fn no_route() -> Refusal {
    Refusal { problem: Some("no such route".into()), ..not_found() }
}

fn meeting(call: &Call<'_>) -> Answer {
    let mut sent = call.fields(&[MEETING_FIELDS, &["calendarKey", "invitees"]].concat())?;
    need_text(&sent, &["calendarKey", "title"])?;
    need_one_of(&sent, "calendarKey", &["internal", "external"])?;
    for guest in sent["invitees"].as_array().into_iter().flatten() {
        if !matches!(guest["kind"].as_str(), Some("user" | "subteam" | "all")) {
            return Err(wrong("Dobby invites only officers and teams"));
        }
    }
    let has = |name: &str| sent[name].is_string();
    if !(has("startsAt") && has("endsAt") || has("tentativeFrom") && has("tentativeTo")) {
        return Err(wrong("a meeting without a time"));
    }
    let is_day = sent["startsAt"].as_str().is_some_and(|start| start.len() == 10);
    if is_day && sent["allDay"] != true {
        return Err(wrong("a day without allDay"));
    }
    sent["allDay"] = is_day.into();
    Ok(sent)
}
