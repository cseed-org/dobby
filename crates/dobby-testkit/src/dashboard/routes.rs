//! The simulated dashboard's routes, with its refusals.

use super::{
    Failure, Request, SCOPES, Shared, SimulatedDashboard, World, begins,
    dates::{day, with_meeting_dates},
    lock,
    records::blank,
};
use crate::server::{hanging, lost};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::Response,
};
use jiff::Timestamp;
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
/// The largest receipt.
const RECEIPT: usize = 10 << 20;

pub struct Refusal {
    status: u16,
    code: &'static str,
    /// Set when no working client asks this.
    problem: Option<String>,
    /// Which conflict over meeting notes it is.
    reason: Option<&'static str>,
}

pub type Answer = Result<Value, Refusal>;

pub fn refuse(status: u16, code: &'static str) -> Refusal {
    Refusal { status, code, problem: None, reason: None }
}

/// What a person can cause, such as an end before the start.
pub fn invalid() -> Refusal {
    refuse(400, "bad_request")
}

/// What only a mistake of Dobby's can cause.
pub fn wrong(problem: impl Into<String>) -> Refusal {
    Refusal { problem: Some(problem.into()), ..invalid() }
}

fn not_found() -> Refusal {
    refuse(404, "not_found")
}

fn conflict() -> Refusal {
    refuse(409, "conflict")
}

/// Dobby has nothing more to do for a meeting's notes.
pub fn over(reason: &'static str) -> Refusal {
    Refusal { reason: Some(reason), ..conflict() }
}

/// A request that got past the door.
pub struct Call<'a> {
    pub path: Vec<&'a str>,
    query: Vec<(String, String)>,
    /// The officer's ID on the dashboard.
    pub officer: Option<String>,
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
    if (&method, whole_path) == (&Method::POST, "/api/bot/status") {
        return world.status(&headers, &body);
    }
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
        Some(Failure::Lost | Failure::Hangs) | None => {}
    }
    if world.is_stopped(&headers) {
        return login_page();
    }
    let answer = world.answer(&method, path, &headers, &body);
    match failure {
        Some(Failure::Lost) => return lost(),
        Some(Failure::Hangs) => return hanging(),
        _ => {}
    }
    match answer {
        Ok(answer) => with_body(200, &answer),
        Err(refusal) => {
            if let Some(problem) = refusal.problem {
                world.unexpected.push(format!("{method} {path}: {problem}"));
            }
            refused_for(refusal.status, refusal.code, refusal.reason)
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
    refused_for(status, code, None)
}

fn refused_for(status: u16, code: &str, reason: Option<&str>) -> Response {
    let mut error = json!({"code": code, "message": "Synthetic text of the dashboard"});
    if let Some(reason) = reason {
        error["details"] = json!({"reason": reason});
    }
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
    pub fn query(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    pub fn only_queries(&self, allowed: &[&str]) -> Result<(), Refusal> {
        match self.query.iter().find(|(name, _)| !allowed.contains(&name.as_str())) {
            Some((name, _)) => Err(wrong(format!("unknown query parameter {name}"))),
            None => Ok(()),
        }
    }

    /// The JSON object that was sent, with no other fields than these.
    pub fn fields(&self, allowed: &[&str]) -> Answer {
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

pub fn need_text(fields: &Value, names: &[&str]) -> Result<(), Refusal> {
    let is_there =
        |name: &&&str| fields[**name].as_str().is_some_and(|text| !text.trim().is_empty());
    match names.iter().find(|name| !is_there(name)) {
        Some(name) => Err(wrong(format!("{name} is missing"))),
        None => Ok(()),
    }
}

pub fn need_one_of(fields: &Value, name: &str, allowed: &[&str]) -> Result<(), Refusal> {
    let known = fields[name].as_str().is_some_and(|text| allowed.contains(&text));
    if known || fields.get(name).is_none() {
        Ok(())
    } else {
        Err(wrong(format!("{name} has an unknown value")))
    }
}

/// A form's file: its name, its type and its content.
fn file(headers: &HeaderMap, body: &[u8]) -> Option<(String, String, Vec<u8>)> {
    let kind = text(headers, "content-type")?;
    let boundary = kind.strip_prefix("multipart/form-data; boundary=")?;
    let find = |text: &[u8], part: &[u8]| text.windows(part.len()).position(|it| it == part);
    let start = find(body, b"name=\"file\"; filename=\"")? + b"name=\"file\"; filename=\"".len();
    let rest = &body[start..];
    let (head, content) = rest.split_at(find(rest, b"\r\n\r\n")?);
    let (name, head) = std::str::from_utf8(head).ok()?.split_once('"')?;
    let head = head.to_lowercase();
    let mime = head.split_once("content-type:").map_or("", |(_, rest)| rest);
    let mime = mime.split([';', '\r']).next().unwrap_or_default().trim();
    let end = format!("\r\n--{boundary}");
    let content = &content[4..];
    let content = content[..find(content, end.as_bytes())?].to_vec();
    Some((name.to_owned(), mime.to_owned(), content))
}

/// A type that the dashboard takes, with content that begins as that type does.
fn is_receipt(mime: &str, content: &[u8]) -> bool {
    let has = |at: usize, mark: &[u8]| content.get(at..).is_some_and(|it| it.starts_with(mark));
    match mime {
        "application/pdf" => has(0, b"%PDF-"),
        "image/png" => has(0, b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => has(0, b"\xff\xd8\xff"),
        "image/webp" => has(0, b"RIFF") && has(8, b"WEBP"),
        "image/heic" => {
            let brands = ["heic", "heix", "hevc", "hevx", "heim", "heis", "mif1", "msf1"];
            has(4, b"ftyp") && brands.iter().any(|brand| has(8, brand.as_bytes()))
        }
        _ => false,
    }
}

/// Whether this is what a bot may tell about itself: nothing else, and no text that anyone wrote.
fn is_status(sent: &Value) -> bool {
    let has_only = |value: &Value, allowed: &[&str]| {
        value.as_object().is_some_and(|it| it.keys().all(|name| allowed.contains(&name.as_str())))
    };
    let is_check = |check: &Value| {
        let name = check["name"].as_str().unwrap_or_default();
        let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c);
        has_only(check, &["name", "ok"])
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name.len() <= 32
            && name.chars().all(is_plain)
            && check["ok"].is_boolean()
    };
    let version = sent["version"].as_str().unwrap_or_default();
    has_only(sent, &["version", "startedAt", "practiceMode", "checks"])
        && (1..=50).contains(&version.len())
        && sent["startedAt"].as_str().is_some_and(|at| at.parse::<Timestamp>().is_ok())
        && (sent["practiceMode"].is_boolean() || sent["practiceMode"].is_null())
        && sent["checks"].as_array().is_some_and(|it| it.len() <= 10 && it.iter().all(is_check))
}

impl World {
    fn is_stopped(&self, headers: &HeaderMap) -> bool {
        self.needs_access
            && (text(headers, "cf-access-client-id") != Some(SimulatedDashboard::ACCESS_ID)
                || text(headers, "cf-access-client-secret")
                    != Some(SimulatedDashboard::ACCESS_SECRET))
    }

    /// The first token is quietly refused after another replaced it.
    fn check_token(&self, headers: &HeaderMap) -> Result<(), Refusal> {
        let sent = text(headers, "authorization").and_then(|it| it.strip_prefix("Bearer "));
        if sent.is_some() && sent == self.token.as_deref() {
            return Ok(());
        }
        let problem =
            (sent != Some(SimulatedDashboard::TOKEN)).then(|| "the token is wrong".to_owned());
        Err(Refusal { problem, ..refuse(401, "unauthenticated") })
    }

    /// `POST /api/bot/status`, which both of the club's bots use.
    fn status(&mut self, headers: &HeaderMap, body: &[u8]) -> Response {
        if self.is_stopped(headers) {
            return login_page();
        }
        let sent: Value = serde_json::from_slice(body).unwrap_or_default();
        self.statuses.push(sent.clone());
        let Some(says) = &self.says else { return refused(404, "not_found") };
        if self.check_token(headers).is_err() {
            return refused(401, "unauthenticated");
        }
        let has_more =
            ["x-dobby-officer", "idempotency-key"].iter().any(|it| headers.contains_key(*it));
        if has_more || !is_status(&sent) {
            let answer = refused(400, "bad_request");
            self.unexpected.push(format!("a status that no bot sends: {sent}"));
            return answer;
        }
        with_body(200, says)
    }

    fn answer(&mut self, method: &Method, path: &str, headers: &HeaderMap, body: &[u8]) -> Answer {
        self.check_token(headers)?;
        let whole = [format!("{method} {path}\n").as_bytes(), body].concat();
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        let query = pairs.map(|(name, value)| (decoded(name), decoded(value))).collect();
        let path: Vec<&str> = path.split('/').collect();
        let [read, change, requests] = SCOPES;
        let scope = match path[0] {
            "purchase-requests" | "design-requests" | "request-options" => requests,
            "officers" => read,
            "calendar-email" | "meeting-notes" => change,
            _ if method == Method::GET => read,
            _ => change,
        };
        if !self.scopes.contains(&scope) {
            return Err(refuse(403, "forbidden"));
        }
        let officer = text(headers, "x-dobby-officer").map(|id| self.officer_by_discord(id));
        let call = Call { path, query, officer: officer.transpose()?, headers, body, whole };
        match (method.as_str(), &call.path[..]) {
            ("POST", ["officers", "check"]) => self.are_active(&call),
            ("GET", _) => self.read(&call),
            _ => self.write(method, &call),
        }
    }

    /// Only the address counts that an officer signs in with.
    fn are_active(&self, call: &Call<'_>) -> Answer {
        call.officer.as_ref().ok_or_else(no_officer)?;
        let sent = call.fields(&["emails"])?;
        let emails = sent["emails"].as_array().ok_or_else(|| wrong("emails is no list"))?;
        if emails.is_empty() || emails.len() > 10 || !emails.iter().all(Value::is_string) {
            return Err(wrong("emails has none, too many, or something else"));
        }
        let is_active = |email: &Value| {
            let email = email.as_str().unwrap_or_default().to_ascii_lowercase();
            self.all("officer").any(|it| it.fields["active"] == true && it.text("email") == email)
        };
        Ok(json!({"active": emails.iter().map(is_active).collect::<Vec<_>>()}))
    }

    fn officer_by_discord(&self, person: &str) -> Result<String, Refusal> {
        let is_them = |officer: &&super::Record| officer.text("discordId") == person;
        let officer = self.all("officer").find(is_them);
        let officer = officer.filter(|officer| officer.fields["active"] == true);
        let officer = officer.ok_or_else(|| refuse(403, "forbidden"))?;
        if officer.fields["pending"] == true {
            return Err(refuse(403, "onboarding_required"));
        }
        Ok(officer.id().to_owned())
    }

    pub fn list(&self, kind: &str) -> Vec<Value> {
        self.all(kind).map(|record| self.view(record)).collect()
    }

    fn one(&self, kind: &str, id: &str) -> Answer {
        let record = self.record(id).filter(|record| record.kind == kind);
        record.map(|record| self.view(record)).ok_or_else(not_found)
    }

    /// Another officer's request is not there.
    pub fn own(&self, kind: &str, id: &str, officer: &str) -> Answer {
        let record = self.record(id).filter(|record| record.owner.as_deref() == Some(officer));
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
            ["calendar-email"] => self.calendar_email(owner()?),
            ["meeting-notes", id] => self.meeting_note(id, owner()?)?,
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

    fn write(&mut self, method: &Method, call: &Call<'_>) -> Answer {
        let officer = call.officer.clone().ok_or_else(no_officer)?;
        Ok(match (method.as_str(), &call.path[..]) {
            ("PATCH", ["events", id]) => {
                let (sent, seen) = call.change(EVENT_FIELDS)?;
                let id = self.once(call, &officer, |world| {
                    world.unchanged("event", id, &seen)?;
                    let fields = world.event_change(id, &officer, sent)?;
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
                let guests = ["addInvitees", "removeInvitees"];
                let (sent, seen) = call.change(&[MEETING_FIELDS, &guests].concat())?;
                let id = self.once(call, &officer, |world| {
                    world.may_change_meeting(id, &seen)?;
                    let emails = world.record(id).unwrap().fields["sendInvites"] == true;
                    if emails && !sent["sendInvites"].is_boolean() {
                        return Err(wrong("the guests get emails, so sendInvites must be sent"));
                    }
                    let sent = world.with_guests(id, sent)?;
                    let sent = with_meeting_dates(&world.record(id).unwrap().fields, sent)?;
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
            ("PUT", ["calendar-email"]) => self.set_calendar_email(call, &officer)?,
            (_, ["meeting-notes", ..]) => self.write_note(method, call, &officer)?,
            (_, ["purchase-requests", ..]) => self.write_purchase(method, call, &officer)?,
            ("POST", ["design-requests"]) => {
                let mut sent = call.fields(DESIGN_FIELDS)?;
                need_text(&sent, &["title", "type", "brief"])?;
                need_one_of(&sent, "type", DESIGN_TYPES)?;
                need_one_of(&sent, "urgency", &["normal", "high"])?;
                day(&sent, "dueDate")?;
                for hidden in ["brief", "formats", "references"] {
                    sent.as_object_mut().unwrap().remove(hidden);
                }
                let id = self.once(call, &officer, |world| {
                    world.event_exists(&sent, invalid)?;
                    Ok(world.add("design_request", Some(officer.clone()), &sent))
                })?;
                json!({"request": self.own("design_request", &id, &officer)?})
            }
            _ => return Err(no_route()),
        })
    }

    /// The meeting's whole list of guests, in place of who is added and taken off.
    fn with_guests(&self, meeting: &str, mut sent: Value) -> Answer {
        let fields = sent.as_object_mut().unwrap();
        let mut given = |name: &str| match fields.remove(name) {
            None => Ok(vec![]),
            Some(Value::Array(guests)) if !guests.is_empty() => Ok(guests),
            Some(_) => Err(wrong(format!("{name} is no list with someone in it"))),
        };
        let (added, removed) = (given("addInvitees")?, given("removeInvitees")?);
        if added.is_empty() && removed.is_empty() {
            return Ok(sent);
        }
        let known = &self.record(meeting).unwrap().fields["invitees"];
        let mut invitees = known.as_array().cloned().unwrap_or_default();
        let invitee = |guest: &Value| json!({"kind": guest["kind"], "ref": guest["id"]});
        for guest in &removed {
            let at = invitees.iter().position(|known| *known == invitee(guest));
            invitees.remove(at.ok_or_else(invalid)?);
        }
        for guest in &added {
            let is_there = match guest["kind"].as_str() {
                Some("user") => {
                    let officer = self.record(guest["id"].as_str().unwrap_or_default());
                    officer.is_some_and(|officer| officer.fields["active"] == true)
                }
                Some("subteam") => self.team(&guest["id"]).is_some(),
                _ => return Err(wrong("Dobby invites only officers and teams")),
            };
            if !is_there || removed.contains(guest) {
                return Err(invalid());
            }
            if !invitees.contains(&invitee(guest)) {
                invitees.push(invitee(guest));
            }
        }
        sent["invitees"] = invitees.into();
        Ok(sent)
    }

    /// Where an officer's own invitations go.
    fn calendar_email(&self, officer: &str) -> Value {
        let fields = &self.record(officer).unwrap().fields;
        let (account, chosen) = (&fields["email"], &fields["calendarEmail"]);
        let used = if chosen.is_null() { account } else { chosen };
        json!({"accountEmail": account, "calendarEmail": chosen, "effectiveEmail": used})
    }

    fn set_calendar_email(&mut self, call: &Call<'_>, officer: &str) -> Answer {
        let sent = call.fields(&["calendarEmail"])?;
        let email = match sent.get("calendarEmail") {
            Some(Value::Null) => None,
            Some(Value::String(email)) => Some(email.trim().to_lowercase()),
            _ => return Err(wrong("calendarEmail is neither an address nor null")),
        };
        if email.as_ref().is_some_and(|email| !email.contains('@')) {
            return Err(invalid());
        }
        self.once(call, officer, |world| {
            let is_theirs = |it: &super::Record| {
                let known = [it.text("email"), it.text("calendarEmail")];
                it.id() != officer && email.as_deref().is_some_and(|email| known.contains(&email))
            };
            if world.all("officer").any(is_theirs) {
                return Err(conflict());
            }
            let account = world.record(officer).unwrap().text("email").to_owned();
            let chosen = email.filter(|email| *email != account);
            world.change(officer, &json!({"calendarEmail": chosen}));
            Ok(officer.to_owned())
        })?;
        Ok(self.calendar_email(officer))
    }

    fn write_purchase(&mut self, method: &Method, call: &Call<'_>, officer: &str) -> Answer {
        let kind = "purchase_request";
        let id = match (method.as_str(), &call.path[1..]) {
            ("POST", []) => self.once(call, officer, |world| {
                let request = world.new_purchase(call)?;
                Ok(world.add(kind, Some(officer.into()), &request))
            })?,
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
                let form = file(call.headers, call.body);
                let (name, mime, content) = form.ok_or_else(|| wrong("a form without a file"))?;
                if name.is_empty() {
                    return Err(wrong("a file without a name"));
                }
                if content.len() > RECEIPT || !is_receipt(&mime, &content) {
                    return Err(invalid());
                }
                self.once(call, officer, |world| {
                    let request = world.own(kind, id, officer)?;
                    if ["denied", "cancelled", "closed"].iter().any(|it| request["status"] == *it) {
                        return Err(conflict());
                    }
                    let count = request["attachments"].as_u64().unwrap();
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
        let today = self.now.to_zoned_datetime(self.zone.clone()).date();
        if day(&sent, "neededBy")?.is_some_and(|day| day < today) {
            return Err(invalid());
        }
        let number = |name: &str| sent[name].as_i64();
        let (Some(quantity), Some(price)) = (number("quantity"), number("unitCostCents")) else {
            return Err(wrong("quantity or unitCostCents is missing"));
        };
        let extra = number("taxShipCents").unwrap_or(0);
        if !(1..=10_000).contains(&quantity) || price < 0 || extra < 0 {
            return Err(invalid());
        }
        self.event_exists(&sent, not_found)?;
        let total = quantity.checked_mul(price).and_then(|total| total.checked_add(extra));
        let total = total.ok_or_else(invalid)?;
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
    pub fn once(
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
        if let Some((request, id)) = self.keys.get(&place) {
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
        if seen == saved { Ok(()) } else { Err(conflict()) }
    }

    fn may_change_meeting(&self, id: &str, seen: &str) -> Result<(), Refusal> {
        let record = self.record(id).filter(|record| record.kind == "meeting");
        let is_event = id.strip_prefix("event-").is_some_and(|id| self.one("event", id).is_ok());
        if is_event || record.ok_or_else(not_found)?.fields["editable"] != true {
            return Err(refuse(403, "forbidden"));
        }
        self.unchanged("meeting", id, seen)
    }

    /// Someone may have deleted it since the officer chose it.
    fn event_exists(&self, sent: &Value, missing: fn() -> Refusal) -> Result<(), Refusal> {
        match sent["eventId"].as_str() {
            Some(id) if self.one("event", id).is_err() => Err(missing()),
            _ => Ok(()),
        }
    }
}

fn no_officer() -> Refusal {
    let problem = Some("no officer is named".into());
    Refusal { problem, ..refuse(403, "forbidden") }
}

pub fn no_route() -> Refusal {
    Refusal { problem: Some("no such route".into()), ..not_found() }
}

fn meeting(call: &Call<'_>) -> Answer {
    let sent = call.fields(&[MEETING_FIELDS, &["calendarKey", "invitees"]].concat())?;
    need_text(&sent, &["calendarKey", "title"])?;
    need_one_of(&sent, "calendarKey", &["internal", "external"])?;
    for guest in sent["invitees"].as_array().into_iter().flatten() {
        if !matches!(guest["kind"].as_str(), Some("user" | "subteam" | "all")) {
            return Err(wrong("Dobby invites only officers and teams"));
        }
    }
    with_meeting_dates(&blank("meeting"), sent)
}
