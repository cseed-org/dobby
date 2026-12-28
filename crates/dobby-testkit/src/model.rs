//! A simulated model endpoint: OpenAI's chat completions, as the club's server on Modal answers
//! them, for the real program and the real client.

use crate::server::{Server, contains, lost, wait_for};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::Response,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// One answer of the model.
#[derive(Clone, Debug)]
pub enum Answer {
    Text(String),
    /// It stops at its limit in the middle of this.
    CutOff(String),
    /// Calls of tools, by name and arguments. The arguments are text, because a model can write
    /// broken JSON.
    Tools(Vec<(String, String)>),
    /// An error with this status.
    Status(u16),
    /// First a 303 to the place where the answer will be, as Modal does when it takes long.
    Later(Box<Answer>),
    /// The connection ends in the middle.
    Lost,
    /// A 200 with this body instead of a completion.
    Raw(String),
}

impl Answer {
    pub fn tool(name: &str, arguments: &Value) -> Self {
        Self::Tools(vec![(name.into(), arguments.to_string())])
    }
}

struct Rule {
    text: String,
    answer: Answer,
}

#[derive(Default)]
struct Script {
    next: VecDeque<Answer>,
    rules: Vec<Rule>,
    later: Vec<Answer>,
    requests: Vec<Value>,
    unexpected: Vec<String>,
}

type Shared = Arc<Mutex<Script>>;

fn lock(shared: &Shared) -> MutexGuard<'_, Script> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answers with what [`answer_next`](Self::answer_next) queued; then by the first rule of
/// [`answer_when`](Self::answer_when) that fits; then with a 500, as when it is broken. A 503 means that it is asleep, and the program
/// asks again.
pub struct SimulatedModel {
    script: Shared,
    address: String,
    _server: Server,
}

impl SimulatedModel {
    pub const KEY: &'static str = "synthetic-model-key";
    pub const NAME: &'static str = "synthetic-model";

    pub fn start() -> Self {
        let script = Shared::default();
        let mut address = String::new();
        let server = Server::start(|own| {
            address = own;
            Router::new().fallback(respond).with_state(Arc::clone(&script))
        });
        Self { script, address, _server: server }
    }

    /// For [`DobbyProcess::new`](crate::DobbyProcess::new). The key goes in `MODEL_API_KEY_FILE`.
    pub fn settings(&self) -> String {
        format!("[model]\nbase_url = '{}'\nname = '{}'\n", self.base_url(), Self::NAME)
    }

    pub fn base_url(&self) -> String {
        format!("{}/v1", self.address)
    }

    pub fn answer_next(&self, answer: Answer) {
        lock(&self.script).next.push_back(answer);
    }

    /// Answers every request whose messages contain `text`. For work whose order a test can't know.
    pub fn answer_when(&self, text: &str, answer: Answer) {
        lock(&self.script).rules.push(Rule { text: text.into(), answer });
    }

    /// The body of every request so far, also of those it refused: all that left the machine.
    pub fn requests(&self) -> Vec<Value> {
        lock(&self.script).requests.clone()
    }

    pub fn wait_for_request(&self, text: &str) -> Value {
        let find = || self.requests().into_iter().find(|body| contains(body, text));
        wait_for(find).unwrap_or_else(|| panic!("no request with {text:?} came"))
    }

    /// Requests that a real server would refuse.
    pub fn unexpected(&self) -> Vec<String> {
        lock(&self.script).unexpected.clone()
    }
}

async fn respond(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut script = lock(&shared);
    let authorization = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
    if !body.is_empty() {
        let sent = serde_json::from_slice(&body);
        let as_text = |_| Value::String(String::from_utf8_lossy(&body).into_owned());
        script.requests.push(sent.unwrap_or_else(as_text));
    }
    let expected = format!("Bearer {}", SimulatedModel::KEY);
    if authorization != Some(expected.as_str()) {
        script.unexpected.push(format!("{method} {}: a wrong key", uri.path()));
        return error(401);
    }
    let answer = match (method.as_str(), uri.path()) {
        ("GET", "/v1/models") => {
            let models = json!([{"id": SimulatedModel::NAME, "object": "model"}]);
            return with_body(200, &json!({"object": "list", "data": models}));
        }
        ("GET", path) if path.starts_with("/results/") => {
            let number = path.trim_start_matches("/results/").parse::<usize>().ok();
            number.and_then(|number| script.later.get(number).cloned())
        }
        ("POST", "/v1/chat/completions") => match check(&body) {
            Ok(request) => {
                let next = script.next.pop_front();
                let rule =
                    script.rules.iter().find(|rule| contains(&request["messages"], &rule.text));
                next.or_else(|| rule.map(|rule| rule.answer.clone())).or(Some(Answer::Status(500)))
            }
            Err(problem) => {
                script.unexpected.push(problem.into());
                Some(Answer::Status(400))
            }
        },
        _ => None,
    };
    let Some(answer) = answer else {
        script.unexpected.push(format!("{method} {}: no such route", uri.path()));
        return error(404);
    };
    match answer {
        Answer::Text(text) => completion(&json!({"role": "assistant", "content": text}), "stop"),
        Answer::CutOff(text) => {
            completion(&json!({"role": "assistant", "content": text}), "length")
        }
        Answer::Tools(calls) => {
            let calls = calls.iter().enumerate().map(|(number, (name, arguments))| {
                let function = json!({"name": name, "arguments": arguments});
                json!({"id": format!("call-{number}"), "type": "function", "function": function})
            });
            let calls: Vec<_> = calls.collect();
            let message = json!({"role": "assistant", "content": null, "tool_calls": calls});
            completion(&message, "tool_calls")
        }
        Answer::Status(status) => error(status),
        Answer::Later(answer) => {
            script.later.push(*answer);
            let mut response = error(303);
            let place = format!("/results/{}", script.later.len() - 1);
            response.headers_mut().insert(header::LOCATION, place.parse().unwrap());
            response
        }
        Answer::Lost => lost(),
        Answer::Raw(text) => Response::new(Body::from(text)),
    }
}

/// What an OpenAI-compatible server insists on.
fn check(body: &[u8]) -> Result<Value, &'static str> {
    let request: Value = serde_json::from_slice(body).map_err(|_| "the body is not JSON")?;
    let messages = request["messages"].as_array().filter(|messages| !messages.is_empty());
    let messages = messages.ok_or("there are no messages")?;
    if request["model"] != SimulatedModel::NAME {
        return Err("the model has another name");
    }
    if request["stream"] == true {
        return Err("streaming is not simulated");
    }
    check_tools(&request)?;
    let mut open_calls: Vec<&Value> = Vec::new();
    for message in messages {
        match message["role"].as_str() {
            Some("system" | "user") if message["content"].is_null() => {
                return Err("a message has no content");
            }
            Some("system" | "user") => {}
            Some("assistant") => {
                let calls = message["tool_calls"].as_array().filter(|calls| !calls.is_empty());
                let is_silent = message["content"].as_str().is_none_or(str::is_empty);
                if calls.is_none() && is_silent {
                    return Err("an assistant message has neither content nor tool calls");
                }
                open_calls.extend(calls.into_iter().flatten().map(|call| &call["id"]));
            }
            Some("tool") => {
                let answered = open_calls.iter().position(|id| **id == message["tool_call_id"]);
                open_calls.remove(answered.ok_or("a tool's result answers no call")?);
            }
            _ => return Err("a message has an unknown role"),
        }
    }
    if open_calls.is_empty() { Ok(request) } else { Err("a tool call has no result") }
}

/// OpenAI's rules for the names and schemas of tools and of structured answers.
fn check_tools(request: &Value) -> Result<(), &'static str> {
    let tools = request["tools"].as_array().into_iter().flatten();
    let tools = tools.map(|tool| (&tool["function"], "parameters"));
    let format = &request["response_format"]["json_schema"];
    let format = format.is_object().then_some((format, "schema"));
    for (described, schema) in tools.chain(format) {
        let name = described["name"].as_str().unwrap_or_default();
        let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
        if !(1..=64).contains(&name.len()) || !name.bytes().all(is_plain) {
            return Err("a tool or schema has an invalid name");
        }
        if described["strict"] == true {
            check_strict(&described[schema])?;
        }
    }
    Ok(())
}

/// With `strict`, no object may have other fields, and none may be left out.
fn check_strict(schema: &Value) -> Result<(), &'static str> {
    let kind = &schema["type"];
    let is_object =
        kind == "object" || kind.as_array().is_some_and(|it| it.contains(&"object".into()));
    let fields = schema["properties"].as_object();
    if is_object || fields.is_some() {
        if schema["additionalProperties"] != false {
            return Err("a strict schema allows additional properties");
        }
        let required = schema["required"].as_array().map_or(&[][..], Vec::as_slice);
        let mut names = fields.into_iter().flat_map(|fields| fields.keys());
        if !names.all(|name| required.iter().any(|known| known == name)) {
            return Err("a strict schema has a field that is not required");
        }
    }
    let inner = ["properties", "$defs", "definitions"].into_iter();
    let inner = inner.filter_map(|name| schema[name].as_object()).flat_map(|all| all.values());
    let choices = schema["anyOf"].as_array().into_iter().flatten();
    inner.chain(choices).chain(schema.get("items")).try_for_each(check_strict)
}

fn completion(message: &Value, reason: &str) -> Response {
    let choice = json!({"index": 0, "message": message, "finish_reason": reason});
    let usage = json!({"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10});
    let body = json!({
        "id": "completion-1", "object": "chat.completion", "created": 0,
        "model": SimulatedModel::NAME, "choices": [choice], "usage": usage,
    });
    with_body(200, &body)
}

fn error(status: u16) -> Response {
    with_body(status, &json!({"error": {"message": "Synthetic failure", "type": "synthetic"}}))
}

fn with_body(status: u16, body: &Value) -> Response {
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() = StatusCode::from_u16(status).unwrap();
    let json = header::HeaderValue::from_static("application/json");
    response.headers_mut().insert(header::CONTENT_TYPE, json);
    response
}
