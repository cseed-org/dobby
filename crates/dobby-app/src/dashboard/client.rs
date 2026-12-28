//! `/api/agent/dobby/*` over HTTP. Reads are tried again. A write is sent again only after a 429 and
//! once after a timeout, with the same key, so it can't happen twice.

use super::limits::Limits;
use crate::http::{Http, Reply, private_address};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, ExposeSecret, Result, SecretString, Sensitive,
    clock::Clock,
    ids::UserId,
    ports::dashboard::{
        Approved, BotAnswer, BotStatus, CalendarEmail, Changes, Dashboard, Design, Event,
        EventChange, EventQuery, Filing, Meeting, MeetingChange, MeetingNote, MeetingResult,
        Moment, NewDesign, NewMeeting, NewMeetingNote, NewPurchase, NoteAnswer, NoteEnd, NoteState,
        Officer, Program, Project, ProjectChange, Purchase, Reader, Receipt, RequestOptions,
        Revision, Told,
    },
};
use jiff::civil::Date;
use reqwest::{
    Method, RequestBuilder, StatusCode, Url,
    header::{CONTENT_TYPE, HeaderValue, USER_AGENT},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{borrow::Cow, sync::Arc, time::Duration};
use tokio::time::Instant;

const TIME_LIMIT: Duration = Duration::from_secs(15);
/// A receipt goes on to Google Drive before the dashboard answers.
const UPLOAD_TIME_LIMIT: Duration = Duration::from_secs(60);
const MAX_ANSWER: u64 = 10 * 1024 * 1024;
const READ_TRIES: u32 = 3;
const WRITE_TRIES: u32 = 3;
const PAGE: &str = "100";
/// Where the dashboard has meeting notes.
const NOTES: &str = "meeting-notes";
/// What every dashboard answers for a route it doesn't have. Other words mean a missing record.
const NO_ROUTE: &str = "Endpoint not found";
/// How many addresses the dashboard takes in one request.
const CHECKED_AT_ONCE: usize = 10;
/// A thousand events are more than any question needs.
const MAX_PAGES: usize = 10;
/// No try of a write begins later than this after the first one: an approved action has two minutes.
const LAST_TRY: Duration = Duration::from_secs(45);
const USUAL_WAIT: Duration = Duration::from_secs(10);

/// Below `/api/`: the routes for Dobby, and one that the club's other bot uses too.
const DOBBY: &[&str] = &["agent", "dobby"];
const BOT: &[&str] = &["bot"];

const NOT_SET_UP: Error = Error::new(ErrorKind::NotConfigured, "asking the dashboard: not set up");

/// Where the dashboard is, and what Dobby shows to get in.
#[derive(Debug)]
pub struct Connection {
    /// For example `https://dashboard.example.org`.
    pub url: String,
    pub token: SecretString,
    /// When the dashboard is behind Cloudflare Access.
    pub access: Option<Access>,
    /// Dobby's own, for the dashboard's log.
    pub version: String,
}

/// Of a Cloudflare Access service token.
#[derive(Debug)]
pub struct Access {
    pub id: SecretString,
    pub secret: SecretString,
}

pub struct Client {
    http: Http,
    uploads: Http,
    limits: Limits,
    connection: Option<Ready>,
    pause: Duration,
}

struct Ready {
    base: Url,
    agent: String,
    token: HeaderValue,
    access: Option<(HeaderValue, HeaderValue)>,
}

fn header(value: &str) -> Result<HeaderValue> {
    let mut value = HeaderValue::from_str(value).map_err(|error| {
        Error::new(ErrorKind::NotConfigured, "reading the dashboard's secrets").caused_by(error)
    })?;
    // Keeps it out of the HTTP library's own logs.
    value.set_sensitive(true);
    Ok(value)
}

impl Ready {
    fn new(connection: &Connection) -> Result<Self> {
        let base = connection.url.trim_end_matches('/');
        let base = format!("{base}/api/");
        let base = private_address("reading the dashboard's address", &base)?;
        let access = connection.access.as_ref().map(|access| {
            Ok::<_, Error>((
                header(access.id.expose_secret())?,
                header(access.secret.expose_secret())?,
            ))
        });
        let token = header(&format!("Bearer {}", connection.token.expose_secret()))?;
        let agent = format!("dobby/{}", connection.version);
        Ok(Self { base, agent, token, access: access.transpose()? })
    }
}

/// One call, which can be sent more than once.
struct Call<'a> {
    context: &'static str,
    method: Method,
    root: &'static [&'static str],
    path: &'a [&'a str],
    query: Vec<(&'static str, String)>,
    officer: Option<UserId>,
    key: Option<Cow<'a, str>>,
    body: Body<'a>,
}

enum Body<'a> {
    None,
    Json(Value),
    File(&'a Receipt),
}

impl<'a> Call<'a> {
    fn read(context: &'static str, path: &'a [&'a str], reader: Reader) -> Self {
        let officer = match reader {
            Reader::Officer(officer) => Some(officer),
            Reader::Dobby => None,
        };
        let (method, query) = (Method::GET, vec![]);
        Self { context, method, root: DOBBY, path, query, officer, key: None, body: Body::None }
    }

    fn write(
        context: &'static str,
        method: Method,
        path: &'a [&'a str],
        by: Approved<'a>,
        body: Body<'a>,
    ) -> Self {
        let (officer, key) = (Some(by.officer()), Some(by.into_key()));
        Self { context, method, root: DOBBY, path, query: vec![], officer, key, body }
    }

    /// For the drafts of meeting notes, which need no approval.
    fn filing(
        context: &'static str,
        method: Method,
        path: &'a [&'a str],
        by: Filing<'a>,
        body: Body<'a>,
    ) -> Self {
        let (officer, key) = (Some(by.officer()), Some(Cow::Borrowed(by.key())));
        Self { context, method, root: DOBBY, path, query: vec![], officer, key, body }
    }
}

impl Client {
    /// Without a connection, every call says that the dashboard isn't set up. `pause` is the wait
    /// before a read is tried again; it grows with each try.
    pub fn new(
        connection: Option<&Connection>,
        pause: Duration,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        Ok(Self {
            http: Http::new(TIME_LIMIT)?,
            uploads: Http::new(UPLOAD_TIME_LIMIT)?,
            limits: Limits::new(clock),
            connection: connection.map(Ready::new).transpose()?,
            pause,
        })
    }

    fn request(&self, call: &Call<'_>) -> Result<RequestBuilder> {
        let ready = self.connection.as_ref().ok_or(NOT_SET_UP)?;
        let mut url = ready.base.clone();
        // Escapes whatever an ID holds, so it can't lead to another route.
        url.path_segments_mut()
            .map_err(|()| Error::internal(call.context))?
            .pop_if_empty()
            .extend(call.root)
            .extend(call.path);
        if !call.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&call.query);
        }
        let http = if matches!(call.body, Body::File(_)) { &self.uploads } else { &self.http };
        let mut request = http
            .request(call.method.clone(), url.as_str())
            .header(USER_AGENT, &ready.agent)
            .header("Authorization", ready.token.clone());
        if let Some((id, secret)) = &ready.access {
            request = request
                .header("CF-Access-Client-Id", id.clone())
                .header("CF-Access-Client-Secret", secret.clone());
        }
        if let Some(officer) = call.officer {
            request = request.header("X-Dobby-Officer", officer.to_string());
        }
        if let Some(key) = &call.key {
            request = request.header("Idempotency-Key", &**key);
        }
        Ok(match &call.body {
            Body::None => request,
            Body::Json(json) => request.json(json),
            Body::File(receipt) => {
                let (kind, body) = form(receipt);
                request.header(CONTENT_TYPE, kind).body(body)
            }
        })
    }

    async fn send(&self, call: &Call<'_>) -> Result<Reply> {
        let request = self.request(call)?;
        if let (None, Some(officer)) = (&call.key, call.officer) {
            self.limits.spend(officer)?;
        }
        Http::reply(call.context, request, MAX_ANSWER).await
    }

    async fn get<T: DeserializeOwned>(&self, call: Call<'_>) -> Result<T> {
        let mut tries = 0;
        loop {
            let error = match self.send(&call).await.and_then(|reply| read(&call, &reply)) {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            tries += 1;
            // Not after a 429: another try would use up more of everyone's share.
            let may_help = matches!(error.kind(), ErrorKind::Unavailable | ErrorKind::Timeout);
            if tries == READ_TRIES || !may_help {
                return Err(error);
            }
            tokio::time::sleep(self.pause * tries * tries).await;
        }
    }

    /// As [`get`](Self::get), and `None` for something that isn't there.
    async fn find<T: DeserializeOwned>(&self, call: Call<'_>) -> Result<Option<T>> {
        match self.get(call).await {
            Ok(found) => Ok(Some(found)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn write<T: DeserializeOwned>(&self, call: Call<'_>) -> Result<T> {
        let (reply, has_timed_out) = self.write_reply(&call).await;
        reply.and_then(|reply| read(&call, &reply)).map_err(|error| {
            // Whatever happened to the repeat, the first one may have been saved.
            if has_timed_out { Error::new(ErrorKind::Unsure, call.context) } else { error }
        })
    }

    /// For meeting notes, which are filed again later under the same key. So this keeps what the
    /// dashboard answered last, also after a timeout.
    async fn file(&self, call: Call<'_>) -> Result<NoteAnswer> {
        read_note(&call, &self.write_reply(&call).await.0?)
    }

    /// Also returns whether this is the answer to a repeat after a timeout.
    async fn write_reply(&self, call: &Call<'_>) -> (Result<Reply>, bool) {
        let start = Instant::now();
        let mut has_timed_out = false;
        for tries_left in (0..WRITE_TRIES).rev() {
            let sent = self.send(call).await;
            let failure = match &sent {
                Ok(reply) => reply.kind(),
                Err(error) => Some(error.kind()),
            };
            // A receipt has no time left for another try.
            let has_time = next_wait(tries_left, start.elapsed(), Some(Duration::ZERO)).is_some();
            if failure == Some(ErrorKind::Timeout) && !has_timed_out && has_time {
                has_timed_out = true;
                continue;
            }
            let reply = match sent {
                Ok(reply) if reply.status == StatusCode::TOO_MANY_REQUESTS => reply,
                sent => return (sent, has_timed_out),
            };
            let Some(wait) = next_wait(tries_left, start.elapsed(), reply.retry_after) else {
                break;
            };
            tokio::time::sleep(wait).await;
        }
        // A repeat is refused like this too, so an earlier try may have been saved.
        let error = Error::new(ErrorKind::Unsure, call.context).code(429).told(
            "The dashboard is too busy, and Dobby can't tell whether that was saved. Check there \
             before you ask again.",
        );
        // It says already that nobody can tell.
        (Err(error), false)
    }
}

/// How long to wait after a 429 before a write is sent again, or `None` if it isn't: there is no try
/// left, or it would begin too late.
fn next_wait(tries_left: u32, passed: Duration, asked: Option<Duration>) -> Option<Duration> {
    let wait = asked.unwrap_or(USUAL_WAIT);
    (tries_left > 0 && passed.saturating_add(wait) <= LAST_TRY).then_some(wait)
}

#[derive(Deserialize)]
struct Refusal {
    error: RefusalCode,
}

#[derive(Deserialize)]
struct RefusalCode {
    code: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    details: Option<RefusalDetails>,
}

#[derive(Deserialize)]
struct RefusalDetails {
    /// Of a conflict over meeting notes. Other routes may have something else here.
    #[serde(default)]
    reason: Option<Value>,
}

/// What came of a call about meeting notes. A 404 can mean that these notes are gone, or that the
/// dashboard is older than meeting notes. Then Dobby must keep what it has.
fn read_note(call: &Call<'_>, reply: &Reply) -> Result<NoteAnswer> {
    let refusal = serde_json::from_slice::<Refusal>(&reply.body).ok().map(|refusal| refusal.error);
    match (reply.status, refusal) {
        (StatusCode::NOT_FOUND, Some(refusal)) if refusal.message != NO_ROUTE => {
            return Ok(NoteAnswer::Over(NoteEnd::Gone));
        }
        (StatusCode::NOT_FOUND, _) => {
            return Err(Error::not_built(call.context)
                .code(404)
                .told("The dashboard has no meeting notes yet. Ask an admin to update it."));
        }
        (StatusCode::CONFLICT, Some(RefusalCode { details: Some(details), .. })) => {
            if let Some(Ok(end)) = details.reason.map(serde_json::from_value) {
                return Ok(NoteAnswer::Over(end));
            }
        }
        _ => {}
    }
    Ok(NoteAnswer::Now(Box::new(read::<NoteReply>(call, reply)?.meeting)))
}

fn read<T: DeserializeOwned>(call: &Call<'_>, reply: &Reply) -> Result<T> {
    let Some(kind) = reply.kind() else {
        // A write has happened by now, so this is not a kind without an effect.
        return serde_json::from_slice(&reply.body)
            .map_err(|error| Error::new(ErrorKind::Unavailable, call.context).caused_by(error));
    };
    let refusal = serde_json::from_slice::<Refusal>(&reply.body).ok();
    let code = refusal.as_ref().map(|refusal| refusal.error.code.as_str());
    let error = |kind| Error::new(kind, call.context).code(reply.status.as_u16().into());
    if is_at_the_door(reply) {
        return Err(error(ErrorKind::NotConfigured).told(
            "Cloudflare Access didn't let Dobby through to the dashboard. Ask an admin to check \
             Dobby's Access token.",
        ));
    }
    Err(match (kind, code) {
        (_, Some("not_configured")) => error(ErrorKind::NotConfigured)
            .told("The dashboard isn't set up for that yet. Ask an admin."),
        (_, Some("storage_quota")) => error(ErrorKind::InvalidInput)
            .told("The dashboard's file storage is full or busy, so the file was not saved. Try again later."),
        (ErrorKind::NotConfigured, _) => error(kind).told(
            "The dashboard no longer accepts Dobby's token. Ask an admin to make a new one and run \
             Dobby's setup again.",
        ),
        (_, Some("onboarding_required")) => {
            error(kind).told("Finish setting up your account on the dashboard first, then ask again.")
        }
        (ErrorKind::NotAllowed, _) => error(kind).told(
            "The dashboard doesn't allow that. Check that your Discord account is linked there and \
             that you may do this.",
        ),
        (ErrorKind::Conflict, _) => error(kind).told(
            "That changed on the dashboard in the meantime, so nothing was saved. Look at it again, \
             then ask again.",
        ),
        (ErrorKind::InvalidInput, _) => {
            error(kind).told("The dashboard didn't accept that. Check the details and try again.")
        }
        _ => error(kind),
    })
}

/// Cloudflare Access answers before the dashboard sees anything: a login page, or a plain 401 or 403.
fn is_at_the_door(reply: &Reply) -> bool {
    let is_refusal = matches!(reply.status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN);
    let is_the_dashboards = || serde_json::from_slice::<Refusal>(&reply.body).is_ok();
    reply.status.is_redirection() || is_refusal && !is_the_dashboards()
}

/// A form with one file. The boundary doesn't occur in the file.
fn form(receipt: &Receipt) -> (String, Vec<u8>) {
    let mut number = 0_u32;
    let boundary = loop {
        let boundary = format!("dobby-receipt-{number:08}");
        let bytes = boundary.as_bytes();
        if !receipt.bytes.windows(bytes.len()).any(|part| part == bytes) {
            break boundary;
        }
        number += 1;
    };
    let is_plain = |c: &char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ');
    let name: String = receipt.name.expose().chars().filter(is_plain).take(100).collect();
    let kind = receipt.content_type;
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\nreceipt\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
         Content-Type: {kind}\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&receipt.bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn json<'a>(context: &'static str, value: &impl Serialize) -> Result<Body<'a>> {
    let json = serde_json::to_value(value);
    json.map(Body::Json).map_err(|error| Error::internal(context).caused_by(error))
}

/// A change with the revision it is based on.
fn change<'a>(context: &'static str, value: &impl Serialize, seen: &Revision) -> Result<Body<'a>> {
    let mut body = json(context, value)?;
    if let Body::Json(Value::Object(fields)) = &mut body {
        fields.insert("expectedUpdatedAt".into(), seen.as_str().into());
    }
    Ok(body)
}

/// The dashboard wraps each answer in an object that names it.
macro_rules! wrapped {
    ($($name:ident { $field:ident: $kind:ty })*) => {$(
        #[derive(Deserialize)]
        struct $name {
            $field: $kind,
        }
    )*};
}
wrapped! {
    OfficersAnswer { officers: Vec<Officer> }
    ActiveAnswer { active: Vec<bool> }
    EventAnswer { event: Event }
    ProgramsAnswer { programs: Vec<Program> }
    ProjectsAnswer { projects: Vec<Project> }
    ProjectAnswer { project: Project }
    CalendarAnswer { items: Vec<Meeting> }
    MeetingAnswer { meeting: Meeting }
    PurchasesAnswer { requests: Vec<Purchase> }
    PurchaseAnswer { request: Purchase }
    DesignsAnswer { requests: Vec<Design> }
    DesignAnswer { request: Design }
    NoteReply { meeting: MeetingNote }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventsAnswer {
    items: Vec<Event>,
    next_cursor: Option<String>,
}

/// For an answer that says nothing more than that it worked.
#[derive(Deserialize)]
struct Done {}

#[async_trait]
impl Dashboard for Client {
    fn is_set_up(&self) -> bool {
        self.connection.is_some()
    }

    async fn tell(&self, status: &BotStatus) -> Result<Told> {
        let mut call = Call::read("telling the dashboard how Dobby is", &["status"], Reader::Dobby);
        (call.method, call.root) = (Method::POST, BOT);
        call.body = json(call.context, status)?;
        let reply = self.send(&call).await?;
        Ok(match reply.status {
            _ if is_at_the_door(&reply) => Told::StoppedAtTheDoor,
            StatusCode::NOT_FOUND => Told::TooOld,
            StatusCode::UNAUTHORIZED => Told::KeyRefused,
            StatusCode::FORBIDDEN => Told::NotOnlyDobbys,
            _ => Told::Heard(read::<BotAnswer>(&call, &reply)?),
        })
    }

    async fn changes(&self, cursor: Option<&str>) -> Result<Changes> {
        let mut call = Call::read("asking what changed", &["changes"], Reader::Dobby);
        call.query.extend(cursor.map(|cursor| ("cursor", cursor.to_owned())));
        self.get(call).await
    }

    async fn officers(&self) -> Result<Vec<Officer>> {
        let call = Call::read("reading the officers", &["officers"], Reader::Dobby);
        Ok(self.get::<OfficersAnswer>(call).await?.officers)
    }

    async fn are_active_officers(
        &self,
        officer: UserId,
        addresses: &[Sensitive],
    ) -> Result<Vec<bool>> {
        let context = "asking whose addresses these are";
        let mut all = Vec::with_capacity(addresses.len());
        for some in addresses.chunks(CHECKED_AT_ONCE) {
            let path = ["officers", "check"];
            let mut call = Call::read(context, &path, Reader::Officer(officer));
            // Changes nothing. In the body, because an address in a URL ends up in logs.
            call.method = Method::POST;
            let some: Vec<&str> = some.iter().map(Sensitive::expose).collect();
            call.body = Body::Json(json!({"emails": some}));
            let active = self.get::<ActiveAnswer>(call).await?.active;
            if active.len() != some.len() {
                return Err(Error::new(ErrorKind::Unavailable, context));
            }
            all.extend(active);
        }
        Ok(all)
    }

    async fn events(&self, reader: Reader, query: &EventQuery) -> Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut call = Call::read("reading events", &["events"], reader);
            call.query = vec![("when", query.when.as_str().into()), ("limit", PAGE.into())];
            let search =
                query.search.as_ref().map(|text| text.expose().chars().take(100).collect());
            let optional = [
                ("q", search),
                ("from", query.from.map(|day| day.to_string())),
                ("to", query.to.map(|day| day.to_string())),
                ("cursor", cursor),
            ];
            call.query
                .extend(optional.into_iter().filter_map(|(name, value)| Some((name, value?))));
            let page: EventsAnswer = self.get(call).await?;
            events.extend(page.items);
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(events)
    }

    async fn event(&self, reader: Reader, id: &str) -> Result<Option<Event>> {
        let path = ["events", id];
        let found = self.find::<EventAnswer>(Call::read("reading an event", &path, reader));
        Ok(found.await?.map(|answer| answer.event))
    }

    async fn programs(&self, reader: Reader) -> Result<Vec<Program>> {
        let call = Call::read("reading programs", &["programs"], reader);
        Ok(self.get::<ProgramsAnswer>(call).await?.programs)
    }

    async fn projects(&self, reader: Reader) -> Result<Vec<Project>> {
        let call = Call::read("reading projects", &["projects"], reader);
        Ok(self.get::<ProjectsAnswer>(call).await?.projects)
    }

    async fn calendar(&self, reader: Reader, from: Date, to: Date) -> Result<Vec<Meeting>> {
        let mut call = Call::read("reading the calendar", &["calendar"], reader);
        call.query = vec![("from", from.to_string()), ("to", to.to_string())];
        Ok(self.get::<CalendarAnswer>(call).await?.items)
    }

    async fn change_event(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        new: &EventChange,
    ) -> Result<Event> {
        let context = "changing an event";
        let (path, body) = (["events", id], change(context, new, seen)?);
        let call = Call::write(context, Method::PATCH, &path, by, body);
        Ok(self.write::<EventAnswer>(call).await?.event)
    }

    async fn change_project(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        new: &ProjectChange,
    ) -> Result<Project> {
        let context = "changing a project";
        let (path, body) = (["projects", id], change(context, new, seen)?);
        let call = Call::write(context, Method::PATCH, &path, by, body);
        Ok(self.write::<ProjectAnswer>(call).await?.project)
    }

    async fn meeting_note(&self, officer: UserId, id: &str) -> Result<NoteAnswer> {
        let path = [NOTES, id];
        let call = Call::read("reading meeting notes", &path, Reader::Officer(officer));
        read_note(&call, &self.send(&call).await?)
    }

    async fn new_meeting_note(&self, by: Filing<'_>, new: &NewMeetingNote) -> Result<NoteAnswer> {
        let context = "starting meeting notes";
        let call = Call::filing(context, Method::POST, &[NOTES], by, json(context, new)?);
        self.file(call).await
    }

    async fn set_note_state(
        &self,
        by: Filing<'_>,
        id: &str,
        state: &NoteState,
    ) -> Result<NoteAnswer> {
        let context = "saying how far meeting notes are";
        let path = [NOTES, id, "state"];
        let call = Call::filing(context, Method::PUT, &path, by, json(context, state)?);
        self.file(call).await
    }

    async fn file_meeting_result(
        &self,
        by: Filing<'_>,
        id: &str,
        result: &MeetingResult,
    ) -> Result<NoteAnswer> {
        let context = "filing meeting notes";
        let path = [NOTES, id, "result"];
        let call = Call::filing(context, Method::PUT, &path, by, json(context, result)?);
        self.file(call).await
    }

    async fn create_meeting(&self, by: Approved<'_>, new: &NewMeeting) -> Result<Meeting> {
        let context = "adding a meeting";
        let mut body = json(context, new)?;
        if let (Body::Json(Value::Object(fields)), Some(Moment::On(_))) = (&mut body, new.starts_at)
        {
            // It takes a date without this for a wrong time.
            fields.insert("allDay".into(), true.into());
        }
        let call = Call::write(context, Method::POST, &["meetings"], by, body);
        Ok(self.write::<MeetingAnswer>(call).await?.meeting)
    }

    async fn change_meeting(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        new: &MeetingChange,
    ) -> Result<Meeting> {
        let context = "changing a meeting";
        let (path, body) = (["meetings", id], change(context, new, seen)?);
        let call = Call::write(context, Method::PATCH, &path, by, body);
        Ok(self.write::<MeetingAnswer>(call).await?.meeting)
    }

    async fn delete_meeting(&self, by: Approved<'_>, id: &str, seen: &Revision) -> Result<()> {
        let path = ["meetings", id];
        let mut call = Call::write("deleting a meeting", Method::DELETE, &path, by, Body::None);
        call.query = vec![("expectedUpdatedAt", seen.as_str().to_owned())];
        self.write::<Done>(call).await.map(drop)
    }

    async fn calendar_email(&self, officer: UserId) -> Result<CalendarEmail> {
        let reader = Reader::Officer(officer);
        self.get(Call::read("reading a calendar address", &["calendar-email"], reader)).await
    }

    async fn set_calendar_email(
        &self,
        by: Approved<'_>,
        address: Option<&Sensitive>,
    ) -> Result<CalendarEmail> {
        let context = "changing a calendar address";
        let body = Body::Json(json!({"calendarEmail": address.map(Sensitive::expose)}));
        self.write(Call::write(context, Method::PUT, &["calendar-email"], by, body)).await
    }

    async fn request_options(&self, officer: UserId) -> Result<RequestOptions> {
        let reader = Reader::Officer(officer);
        self.get(Call::read("reading a request's choices", &["request-options"], reader)).await
    }

    async fn purchases(&self, officer: UserId) -> Result<Vec<Purchase>> {
        let reader = Reader::Officer(officer);
        let call = Call::read("reading purchase requests", &["purchase-requests"], reader);
        Ok(self.get::<PurchasesAnswer>(call).await?.requests)
    }

    async fn purchase(&self, officer: UserId, id: &str) -> Result<Option<Purchase>> {
        let path = ["purchase-requests", id];
        let call = Call::read("reading a purchase request", &path, Reader::Officer(officer));
        Ok(self.find::<PurchaseAnswer>(call).await?.map(|answer| answer.request))
    }

    async fn create_purchase(&self, by: Approved<'_>, new: &NewPurchase) -> Result<Purchase> {
        let context = "making a purchase request";
        let body = json(context, new)?;
        let call = Call::write(context, Method::POST, &["purchase-requests"], by, body);
        Ok(self.write::<PurchaseAnswer>(call).await?.request)
    }

    async fn submit_purchase(&self, by: Approved<'_>, id: &str) -> Result<Purchase> {
        let path = ["purchase-requests", id, "submit"];
        let context = "submitting a purchase request";
        let call = Call::write(context, Method::POST, &path, by, Body::None);
        Ok(self.write::<PurchaseAnswer>(call).await?.request)
    }

    async fn attach_receipt(&self, by: Approved<'_>, id: &str, receipt: &Receipt) -> Result<()> {
        let path = ["purchase-requests", id, "attachments"];
        let body = Body::File(receipt);
        let call = Call::write("adding a receipt", Method::POST, &path, by, body);
        self.write::<Done>(call).await.map(drop)
    }

    async fn designs(&self, officer: UserId) -> Result<Vec<Design>> {
        let reader = Reader::Officer(officer);
        let call = Call::read("reading design requests", &["design-requests"], reader);
        Ok(self.get::<DesignsAnswer>(call).await?.requests)
    }

    async fn design(&self, officer: UserId, id: &str) -> Result<Option<Design>> {
        let path = ["design-requests", id];
        let call = Call::read("reading a design request", &path, Reader::Officer(officer));
        Ok(self.find::<DesignAnswer>(call).await?.map(|answer| answer.request))
    }

    async fn create_design(&self, by: Approved<'_>, new: &NewDesign) -> Result<Design> {
        let context = "making a design request";
        let body = json(context, new)?;
        let call = Call::write(context, Method::POST, &["design-requests"], by, body);
        Ok(self.write::<DesignAnswer>(call).await?.request)
    }
}

#[cfg(test)]
mod tests;
