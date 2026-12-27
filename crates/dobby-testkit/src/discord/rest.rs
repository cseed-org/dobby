//! The REST API: the routes Dobby may need, with Discord's refusals. Any other route is a 404 and is
//! listed as unexpected.

use super::{
    Shared, files, gateway, interactions, json,
    world::{
        APPLICATION, Channel, DM, DOBBY, GUILD, HISTORY, MAKE_PRIVATE_THREADS, MAKE_PUBLIC_THREADS,
        MISSING_ACCESS, MISSING_PERMISSIONS, PRIVATE_THREAD, PUBLIC_THREAD, Posted, Refusal,
        UNKNOWN_CHANNEL, UNKNOWN_MEMBER, UNKNOWN_MESSAGE, VIEW, World, check_body, pings, refuse,
    },
};
use crate::server::lost;
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::Response,
};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// One request that Dobby sent.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// Without `/api/v10`, for example `/channels/1/messages`.
    pub path: String,
    pub body: Value,
}

/// How a request goes wrong.
#[derive(Clone, Copy, Debug)]
pub enum Failure {
    /// 429. A client that comes back too early gets another one, and is listed as unexpected.
    RateLimit { seconds: f32 },
    /// The same, for every route.
    GlobalRateLimit { seconds: f32 },
    /// Nothing happens, and this is the answer: a 500, for example.
    Status(u16),
    /// It happens, and the answer gets lost on the way.
    LoseAnswer,
}

struct Rule {
    method: String,
    path: String,
    failure: Failure,
}

#[derive(Default)]
pub struct Rules {
    failures: Vec<Rule>,
    /// Until when requests that match have to wait.
    limits: Vec<(Rule, Instant)>,
    pub requests: Vec<Request>,
    /// What real Discord would not have liked, or this one does not know.
    pub unexpected: Vec<String>,
    /// Refusals that the test provokes.
    pub expected: Vec<Expected>,
    /// The message that each one made, and when.
    nonces: BTreeMap<String, (u64, Timestamp)>,
}

/// Refusals that only a mistake of Dobby's can cause: too many files, an invalid, empty or too
/// large body, a second first answer, and an answer that comes too late.
const MISTAKES: [u32; 7] = [30015, 40005, 50035, 50006, 40060, 10062, 50027];
/// How long Discord remembers a nonce: "the past few minutes".
const NONCE_TIME: SignedDuration = SignedDuration::from_mins(5);

impl Rule {
    fn matches(&self, request: &Request) -> bool {
        request.method == self.method && request.path.contains(&self.path)
    }
}

/// A refusal with this code, for a request with this method and this in its path.
pub struct Expected {
    pub method: String,
    pub path: String,
    pub code: u32,
}

impl Expected {
    fn matches(&self, request: &Request, refusal: &Refusal) -> bool {
        refusal.code == self.code
            && request.method == self.method
            && request.path.contains(&self.path)
    }
}

impl Rules {
    pub fn fail_next(&mut self, method: &str, path: &str, failure: Failure) {
        self.failures.push(Rule { method: method.into(), path: path.into(), failure });
    }

    fn note_refusal(&mut self, request: &Request, refusal: &Refusal) {
        if let Some(at) = self.expected.iter().position(|it| it.matches(request, refusal)) {
            self.expected.remove(at);
        } else if MISTAKES.contains(&refusal.code) {
            let Refusal { code, message, .. } = refusal;
            self.unexpected.push(format!("{} {}: {code} {message}", request.method, request.path));
        }
    }

    fn failure(&mut self, request: &Request) -> Option<Failure> {
        let now = Instant::now();
        self.limits.retain(|(_, until)| *until > now);
        let limited = self.limits.iter().find(|(rule, _)| {
            matches!(rule.failure, Failure::GlobalRateLimit { .. }) || rule.matches(request)
        });
        if let Some((rule, until)) = limited {
            self.unexpected.push(format!("{} {}: did not wait", request.method, request.path));
            let seconds = (*until - now).as_secs_f32();
            return Some(match rule.failure {
                Failure::GlobalRateLimit { .. } => Failure::GlobalRateLimit { seconds },
                _ => Failure::RateLimit { seconds },
            });
        }
        let at = self.failures.iter().position(|rule| rule.matches(request))?;
        let rule = self.failures.remove(at);
        let failure = rule.failure;
        if let Failure::RateLimit { seconds } | Failure::GlobalRateLimit { seconds } = failure {
            // A little less, because the client counts from when the answer arrives.
            self.limits.push((rule, now + Duration::from_secs_f32(seconds * 0.9)));
        }
        Some(failure)
    }
}

/// Status and body.
pub type Reply = (u16, Option<Value>);

const OK_EMPTY: Reply = (204, None);

pub fn found(body: Value) -> Reply {
    (200, Some(body))
}

pub async fn answer(
    State(shared): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().replace("%40", "@");
    if let Some(file) = path.strip_prefix("/attachments/") {
        let query = uri.query().unwrap_or_default();
        let known = shared.look(|world| files::download(world, file, query));
        return known
            .map_or_else(|| respond((404, None)), |bytes| Response::new(Body::from(bytes)));
    }
    let Some(path) = path.strip_prefix("/api/v10") else { return respond((404, None)) };
    let kind = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
    let parsed = files::read(kind.unwrap_or_default(), &body);
    let is_readable = parsed.is_some();
    let (json, uploads) = parsed.unwrap_or_default();
    let mut request = Request { method: method.to_string(), path: path.to_owned(), body: json };
    let token = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
    let expected = format!("Bot {}", super::SimulatedDiscord::TOKEN);
    let is_dobby = token == Some(expected.as_str());
    let failure = shared.change(|world| {
        world.rules.requests.push(request.clone());
        if !is_readable {
            let what =
                format!("{} {}: the body is neither JSON nor a form", request.method, request.path);
            world.rules.unexpected.push(what);
        }
        world.rules.failure(&request)
    });
    match failure {
        Some(Failure::RateLimit { seconds }) => return rate_limited(seconds, false),
        Some(Failure::GlobalRateLimit { seconds }) => return rate_limited(seconds, true),
        Some(Failure::Status(status)) => {
            return respond((status, Some(json!({"message": "Synthetic failure", "code": 0}))));
        }
        Some(Failure::LoseAnswer) | None => {}
    }
    let query = uri.query().unwrap_or_default();
    let reply = shared.change(|world| {
        let reply = files::keep(world, body.len(), &mut request.body, uploads);
        let reply = reply.and_then(|()| route(world, &request, query, is_dobby));
        reply.unwrap_or_else(|refusal| {
            world.rules.note_refusal(&request, &refusal);
            (refusal.status, Some(json!({"message": refusal.message, "code": refusal.code})))
        })
    });
    if failure.is_some() { lost() } else { respond(reply) }
}

fn respond((status, body): Reply) -> Response {
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(status).unwrap();
    response.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    response
}

fn rate_limited(seconds: f32, global: bool) -> Response {
    let body = json!({
        "message": "You are being rate limited.", "retry_after": seconds, "global": global,
    });
    let mut response = respond((429, Some(body)));
    let mut set = |name: &'static str, value: String| {
        response.headers_mut().insert(name, value.parse().unwrap());
    };
    set("retry-after", format!("{:.0}", seconds.ceil()));
    set("x-ratelimit-scope", if global { "global" } else { "user" }.into());
    if global {
        set("x-ratelimit-global", "true".into());
    } else {
        set("x-ratelimit-bucket", "synthetic".into());
        set("x-ratelimit-limit", "5".into());
        set("x-ratelimit-remaining", "0".into());
        set("x-ratelimit-reset-after", format!("{seconds:.3}"));
    }
    response
}

fn route(
    world: &mut World,
    request: &Request,
    query: &str,
    is_dobby: bool,
) -> Result<Reply, Refusal> {
    let parts: Vec<_> = request.path.split('/').skip(1).collect();
    let (method, body) = (request.method.as_str(), &request.body);
    // These two carry a token of their own in the path.
    match (method, parts.as_slice()) {
        ("POST", ["interactions", id, token, "callback"]) => {
            let with_response = query.contains("with_response=true");
            return interactions::callback(world, number(id)?, token, body, with_response);
        }
        (_, ["webhooks", application, token, rest @ ..]) => {
            is(application, APPLICATION)?;
            return interactions::webhook(world, method, token, rest, body);
        }
        _ if !is_dobby => return Err(refuse(401, 0, "401: Unauthorized")),
        _ => {}
    }
    match (method, parts.as_slice()) {
        ("GET", ["gateway"]) => Ok(found(json!({"url": socket(world)}))),
        ("GET", ["gateway", "bot"]) => Ok(found(json!({
            "url": socket(world), "shards": 1,
            "session_start_limit":
                {"total": 1000, "remaining": 999, "reset_after": 0, "max_concurrency": 1},
        }))),
        ("GET", ["users", "@me"]) => Ok(found(gateway::bot(world))),
        ("GET", ["applications", "@me"] | ["oauth2", "applications", "@me"]) => Ok(found(json!({
            "id": APPLICATION.to_string(), "name": "Dobby", "description": "", "icon": null,
            "bot_public": false, "bot_require_code_grant": false, "verify_key": "synthetic",
            "team": null, "flags": 0, "rpc_origins": [], "bot": gateway::bot(world),
        }))),
        ("POST", ["users", "@me", "channels"]) => {
            let person = body["recipient_id"].as_str().and_then(|id| id.parse().ok());
            let known = person.filter(|id| world.people.contains_key(id) && *id != DOBBY);
            let id = world.dm(known.ok_or(refuse(400, 50033, "Invalid Recipient(s)"))?);
            Ok(found(json::channel(world, world.channel(id))))
        }
        (_, ["applications", application, rest @ ..]) => {
            is(application, APPLICATION)?;
            interactions::commands(world, method, rest, body)
        }
        ("GET", ["guilds", guild, rest @ ..]) => {
            is(guild, GUILD)?;
            in_server(world, rest, query)
        }
        (_, ["channels", id, rest @ ..]) => {
            let id = number(id)?;
            if !world.channels.contains_key(&id) {
                return Err(UNKNOWN_CHANNEL);
            }
            // Also a private thread that Dobby is not in.
            if !world.can(DOBBY, id, VIEW) {
                return Err(MISSING_ACCESS);
            }
            in_channel(world, method, id, rest, query, body)
        }
        _ => Err(unknown(world, request)),
    }
}

fn unknown(world: &mut World, request: &Request) -> Refusal {
    world.rules.unexpected.push(format!("{} {}: no such route", request.method, request.path));
    refuse(404, 0, "404: Not Found")
}

pub fn no_route(world: &mut World, method: &str, rest: &[&str]) -> Refusal {
    world.rules.unexpected.push(format!("{method} …/{}: no such route", rest.join("/")));
    refuse(404, 0, "404: Not Found")
}

fn number(id: &str) -> Result<u64, Refusal> {
    id.parse().map_err(|_| refuse(400, 50035, "Invalid Form Body"))
}

fn is(id: &str, expected: u64) -> Result<(), Refusal> {
    if number(id)? == expected { Ok(()) } else { Err(refuse(404, 10004, "Unknown Guild")) }
}

fn socket(world: &World) -> String {
    world.address.replacen("http", "ws", 1)
}

fn parameter(query: &str, name: &str) -> Option<u64> {
    let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
    pairs.find(|(known, _)| *known == name)?.1.parse().ok()
}

fn in_server(world: &mut World, rest: &[&str], query: &str) -> Result<Reply, Refusal> {
    let all = |keep: &dyn Fn(&&Channel) -> bool| -> Vec<Value> {
        world.channels.values().filter(keep).map(|known| json::channel(world, known)).collect()
    };
    Ok(found(match rest {
        [] => json::guild(world),
        ["channels"] => all(&|known| known.kind != DM && !known.is_thread()).into(),
        ["roles"] => world.roles.values().map(json::role).collect::<Vec<_>>().into(),
        ["threads", "active"] => {
            let threads = all(&|known| {
                known.is_thread() && !known.archived && world.can(DOBBY, known.id, VIEW)
            });
            json!({"threads": threads, "members": []})
        }
        ["members"] => {
            let after = parameter(query, "after").unwrap_or_default();
            let limit = parameter(query, "limit").unwrap_or(1);
            let members = world.people.values().filter(|known| known.in_server && known.id > after);
            let members = members.take(usize::try_from(limit).unwrap_or(1000));
            members.map(|known| json::member(world, known)).collect::<Vec<_>>().into()
        }
        ["members", person] => {
            let known = world.people.get(&number(person)?).filter(|known| known.in_server);
            json::member(world, known.ok_or(UNKNOWN_MEMBER)?)
        }
        _ => return Err(no_route(world, "GET", rest)),
    }))
}

fn in_channel(
    world: &mut World,
    method: &str,
    id: u64,
    rest: &[&str],
    query: &str,
    body: &Value,
) -> Result<Reply, Refusal> {
    match (method, rest) {
        ("GET", []) => Ok(found(json::channel(world, world.channel(id)))),
        ("PATCH", []) => {
            let thread = world.channels.get_mut(&id).filter(|known| known.is_thread());
            let thread = thread.ok_or(MISSING_PERMISSIONS)?;
            if let Some(archived) = body["archived"].as_bool() {
                thread.archived = archived;
            }
            if let Some(name) = body["name"].as_str() {
                name.clone_into(&mut thread.name);
            }
            world.tell_about_channel("UPDATE", id);
            Ok(found(json::channel(world, world.channel(id))))
        }
        ("POST", ["typing"]) => Ok(OK_EMPTY),
        ("GET", ["messages"]) => Ok(found(history(world, id, query))),
        ("POST", ["messages"]) => send(world, id, body),
        ("POST", ["threads"]) => {
            let kind = if body["type"] == PUBLIC_THREAD { PUBLIC_THREAD } else { PRIVATE_THREAD };
            start_thread(world, id, kind, None, body)
        }
        ("GET", ["threads", "archived", kind])
        | ("GET", ["users", "@me", "threads", "archived", kind]) => {
            let kind = if *kind == "public" { PUBLIC_THREAD } else { PRIVATE_THREAD };
            let threads = world.channels.values().filter(|known| {
                known.parent == Some(id)
                    && known.kind == kind
                    && known.archived
                    && world.can(DOBBY, known.id, VIEW)
            });
            let threads: Vec<_> = threads.map(|known| json::channel(world, known)).collect();
            Ok(found(json!({"threads": threads, "members": [], "has_more": false})))
        }
        ("GET", ["thread-members"]) => {
            let members = world.channel(id).members.iter();
            let members = members.map(|person| json::thread_member(world, id, *person));
            Ok(found(members.collect::<Vec<_>>().into()))
        }
        ("GET", ["thread-members", person]) => {
            let person = number(person)?;
            let is_in = world.channel(id).members.contains(&person);
            let member = is_in.then(|| json::thread_member(world, id, person));
            Ok(found(member.ok_or(UNKNOWN_MEMBER)?))
        }
        ("PUT", ["thread-members", person]) => {
            let person = if *person == "@me" { DOBBY } else { number(person)? };
            world.channels.get_mut(&id).ok_or(UNKNOWN_CHANNEL)?.members.insert(person);
            Ok(OK_EMPTY)
        }
        (_, ["messages", message, rest @ ..]) => {
            let message = number(message)?;
            let known = world.messages.get(&message);
            let known = known.filter(|known| known.channel == id && known.private_to.is_none());
            let author = known.ok_or(UNKNOWN_MESSAGE)?.author;
            let is_own = author == DOBBY;
            match (method, rest) {
                ("GET", []) if world.can(DOBBY, id, HISTORY) => {
                    Ok(found(json::message(world, &world.messages[&message], false)))
                }
                ("GET", []) => Err(MISSING_ACCESS),
                ("PATCH", []) if is_own => edit(world, message, body),
                ("PATCH", []) => {
                    Err(refuse(403, 50005, "Cannot edit a message authored by another user"))
                }
                ("DELETE", []) if is_own => {
                    world.delete_messages(id, &[message]);
                    Ok(OK_EMPTY)
                }
                ("DELETE", []) => Err(MISSING_PERMISSIONS),
                ("PUT" | "DELETE", ["reactions", ..]) => Ok(OK_EMPTY),
                ("POST", ["threads"]) => {
                    start_thread(world, id, PUBLIC_THREAD, Some(message), body)
                }
                _ => Err(no_route(world, method, rest)),
            }
        }
        _ => Err(no_route(world, method, rest)),
    }
}

/// Newest first, as Discord sends them. Nothing without the permission to read history.
fn history(world: &World, channel: u64, query: &str) -> Value {
    let limit = parameter(query, "limit").unwrap_or(50).clamp(1, 100);
    let limit = usize::try_from(limit).unwrap();
    let (before, after) = (parameter(query, "before"), parameter(query, "after"));
    let can_read = world.can(DOBBY, channel, HISTORY);
    let messages = world.messages.values().filter(|known| {
        can_read
            && known.channel == channel
            && known.private_to.is_none()
            && before.is_none_or(|before| known.id < before)
            && after.is_none_or(|after| known.id > after)
    });
    let mut messages: Vec<_> = messages.collect();
    if after.is_some() {
        messages.truncate(limit);
    } else {
        messages.drain(..messages.len().saturating_sub(limit));
    }
    messages.iter().rev().map(|known| json::message(world, known, false)).collect::<Vec<_>>().into()
}

fn send(world: &mut World, channel: u64, body: &Value) -> Result<Reply, Refusal> {
    let place = world.channel(channel);
    if place.kind == DM {
        for person in place.members.iter().map(|person| world.person(*person)) {
            if !person.in_server {
                return Err(refuse(403, 50278, "Cannot send messages to this user"));
            }
            if person.closed_dms {
                return Err(refuse(403, 50007, "Cannot send messages to this user"));
            }
        }
    }
    if !world.can_send(DOBBY, channel) {
        return Err(MISSING_PERMISSIONS);
    }
    check_body(body)?;
    let reply_to = body["message_reference"]["message_id"].as_str().and_then(|id| id.parse().ok());
    if reply_to.is_some() && !world.can(DOBBY, channel, HISTORY) {
        return Err(refuse(
            400,
            160_002,
            "Cannot reply without permission to read message history",
        ));
    }
    let is_there = |id: &u64| world.messages.get(id).is_some_and(|known| known.channel == channel);
    let must_exist = body["message_reference"]["fail_if_not_exists"] != false;
    if reply_to.as_ref().is_some_and(|id| !is_there(id)) && must_exist {
        return Err(refuse(400, 50035, "Invalid Form Body"));
    }
    let nonce = &body["nonce"];
    let nonce = nonce.as_str().map_or_else(|| nonce.to_string(), str::to_owned);
    if !body["nonce"].is_null() && nonce.chars().count() > 25 {
        return Err(refuse(400, 50035, "Invalid Form Body"));
    }
    let nonce = (body["enforce_nonce"] == true && !body["nonce"].is_null()).then_some(nonce);
    let now = world.now;
    world.rules.nonces.retain(|_, (_, sent)| *sent + NONCE_TIME > now);
    if let Some((id, _)) = nonce.as_ref().and_then(|nonce| world.rules.nonces.get(nonce)) {
        return Ok(found(json::message(world, &world.messages[id], false)));
    }
    let reply_to = reply_to.filter(is_there);
    let files = files::of_message(body, &[])?;
    let id = world.post(Posted { reply_to, files, ..written(body, channel) });
    if let Some(nonce) = nonce {
        world.rules.nonces.insert(nonce, (id, now));
    }
    Ok(found(json::message(world, &world.messages[&id], false)))
}

/// Dobby's message from a request's body, not posted yet and without its files.
pub fn written(body: &Value, channel: u64) -> Posted {
    let content = body["content"].as_str().unwrap_or_default().to_owned();
    Posted {
        id: 0,
        channel,
        author: DOBBY,
        pings: pings(&content, body.get("allowed_mentions").filter(|allowed| !allowed.is_null())),
        content,
        components: body
            .get("components")
            .filter(|list| list.is_array())
            .cloned()
            .unwrap_or(json!([])),
        flags: body["flags"].as_u64().unwrap_or_default(),
        sent: jiff::Timestamp::UNIX_EPOCH,
        edited: None,
        reply_to: None,
        files: Vec::new(),
        private_to: None,
    }
}

/// Changes the fields that the body has, and leaves the others.
pub fn edit(world: &mut World, id: u64, body: &Value) -> Result<Reply, Refusal> {
    let old = &world.messages[&id];
    if world.channel(old.channel).archived {
        return Err(refuse(400, 50083, "Thread is archived"));
    }
    let new = written(body, old.channel);
    let content = if body.get("content").is_some() { new.content } else { old.content.clone() };
    let components =
        if body.get("components").is_some() { new.components } else { old.components.clone() };
    let files = files::of_message(body, &old.files)?;
    check_body(&json!({"content": content, "components": components, "files": files}))?;
    let now = world.now;
    world.change_message(id, |message| {
        message.content = content;
        message.components = components;
        message.files = files;
        message.edited = Some(now);
        message.flags &= !super::world::LOADING;
        message.pings.extend(new.pings);
    });
    Ok(found(json::message(world, &world.messages[&id], false)))
}

fn start_thread(
    world: &mut World,
    parent: u64,
    kind: u8,
    message: Option<u64>,
    body: &Value,
) -> Result<Reply, Refusal> {
    let name = body["name"].as_str().unwrap_or_default();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(refuse(400, 50035, "Invalid Form Body"));
    }
    if world.channel(parent).kind != super::world::TEXT {
        return Err(refuse(400, 50024, "Cannot execute action on this channel type"));
    }
    let needed = if kind == PUBLIC_THREAD { MAKE_PUBLIC_THREADS } else { MAKE_PRIVATE_THREADS };
    if !world.can(DOBBY, parent, needed) {
        return Err(MISSING_PERMISSIONS);
    }
    let id = message.unwrap_or_else(|| world.new_id());
    if world.channels.contains_key(&id) {
        return Err(refuse(400, 160_004, "A thread has already been created for this message"));
    }
    world.add_thread(id, parent, kind, name, &[DOBBY], true);
    Ok((201, Some(json::channel(world, world.channel(id)))))
}
