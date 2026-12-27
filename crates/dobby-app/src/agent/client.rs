//! The club's model endpoint, which speaks OpenAI's chat completions.

use crate::http::Http;
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, ExposeSecret, Result, SecretString,
    ports::model::{
        Model, ModelMessage, ModelReply, ModelRequest, ModelToolCall, OutputFormat, TokenUse,
    },
    redaction::FromModel,
};
use reqwest::{Method, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::{Mutex, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

const CONTEXT: &str = "asking the model";
/// After this many failures in a row, nobody waits for the model for a while.
const FAILURES: u32 = 3;
const PAUSE: Duration = Duration::from_secs(60);

pub struct ModelClient {
    http: Http,
    url: Url,
    name: String,
    key: SecretString,
    pause: Pause,
}

impl ModelClient {
    /// Enough for an endpoint that starts from cold. Modal answers slow requests with a redirect
    /// every 150 seconds, which counts towards it.
    pub const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);

    /// `base_url` ends before `/chat/completions`. The key travels with every request, so the address
    /// needs HTTPS unless it is on this machine.
    pub fn new(
        base_url: &str,
        name: &str,
        key: SecretString,
        time_limit: Duration,
    ) -> Result<Self> {
        let refuse = || Error::new(ErrorKind::NotConfigured, "reading the model's address");
        let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
        let url = Url::parse(&url).map_err(|error| refuse().caused_by(error))?;
        let host = url.host_str().unwrap_or_default();
        let is_local = host == "localhost"
            || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback());
        if url.scheme() != "https" && !(url.scheme() == "http" && is_local) {
            return Err(refuse());
        }
        let http = Http::following_results(time_limit)?;
        Ok(Self { http, url, name: name.to_owned(), key, pause: Pause::default() })
    }

    async fn ask(&self, request: &ModelRequest) -> Result<ModelReply> {
        let body = self
            .http
            .request(Method::POST, self.url.as_str())
            .bearer_auth(self.key.expose_secret())
            .json(&body(&self.name, request));
        read(Http::json(CONTEXT, body).await.map_err(as_a_question)?)
    }
}

#[async_trait]
impl Model for ModelClient {
    /// Tries once. A job is tried again by its runner, and a person can ask again.
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        self.pause.check()?;
        let started = Instant::now();
        let result = self.ask(request).await;
        self.pause.note(&result);
        if let Ok(reply) = &result {
            let TokenUse { input, output } = reply.tokens;
            let seconds = started.elapsed().as_secs();
            tracing::info!(input, output, seconds, cut_off = reply.cut_off, "the model answered");
        }
        result
    }
}

/// A question changes nothing, so no failure leaves anything unsure, and what the endpoint refuses is
/// Dobby's fault and not the person's.
fn as_a_question(error: Error) -> Error {
    let kind = match error.kind() {
        // Also a wrong address or model name.
        ErrorKind::NotAllowed | ErrorKind::NotFound => ErrorKind::NotConfigured,
        ErrorKind::Unsure | ErrorKind::Conflict => ErrorKind::Unavailable,
        ErrorKind::InvalidInput => ErrorKind::Internal,
        kind => kind,
    };
    error.with_kind(kind)
}

#[derive(Default)]
struct Pause(Mutex<Failures>);

#[derive(Default)]
struct Failures {
    in_a_row: u32,
    until: Option<Instant>,
}

impl Pause {
    fn check(&self) -> Result<()> {
        let failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if failures.until.is_some_and(|until| Instant::now() < until) {
            return Err(Error::new(ErrorKind::Unavailable, "asking the model: it is paused"));
        }
        Ok(())
    }

    fn note<T>(&self, result: &Result<T>) {
        let mut failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Err(error) if error.kind().may_pass() => {
                failures.in_a_row += 1;
                if failures.in_a_row >= FAILURES {
                    failures.until = Some(Instant::now() + PAUSE);
                }
            }
            _ => *failures = Failures::default(),
        }
    }
}

fn body(name: &str, request: &ModelRequest) -> Value {
    let messages: Vec<_> = request.messages.iter().map(message).collect();
    let mut body = json!({
        "model": name,
        "messages": messages,
        "max_tokens": request.max_tokens,
    });
    match &request.output {
        OutputFormat::Json { name, schema } => {
            body["temperature"] = json!(0);
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {"name": name, "schema": schema, "strict": true},
            });
        }
        OutputFormat::Tools(tools) if !tools.is_empty() => {
            let tool = |tool: &dobby_core::ports::model::ToolDefinition| {
                json!({"type": "function", "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                    "strict": true,
                }})
            };
            body["temperature"] = json!(0);
            body["tools"] = tools.iter().map(tool).collect();
            body["tool_choice"] = json!("auto");
        }
        OutputFormat::Text | OutputFormat::Tools(_) => {}
    }
    body
}

fn message(message: &ModelMessage) -> Value {
    match message {
        ModelMessage::System(text) => json!({"role": "system", "content": text.as_str()}),
        ModelMessage::User(text) => json!({"role": "user", "content": text.as_str()}),
        ModelMessage::Assistant(text) => json!({"role": "assistant", "content": text.as_str()}),
        ModelMessage::ToolCalls(calls) => {
            let call = |call: &ModelToolCall| {
                let (name, arguments) = (&call.name, call.arguments.as_str());
                let function = json!({"name": name, "arguments": arguments});
                json!({"id": call.id, "type": "function", "function": function})
            };
            let calls: Vec<_> = calls.iter().map(call).collect();
            json!({"role": "assistant", "content": null, "tool_calls": calls})
        }
        ModelMessage::ToolResult { call_id, content } => {
            json!({"role": "tool", "tool_call_id": call_id, "content": content.as_str()})
        }
    }
}

// Without `Debug`: these hold what the model wrote.
#[derive(Deserialize)]
struct Completion {
    choices: Vec<Choice>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    message: Answer,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Answer {
    content: Option<String>,
    tool_calls: Option<Vec<Call>>,
}

#[derive(Deserialize)]
struct Call {
    #[serde(default)]
    id: String,
    function: Function,
}

#[derive(Deserialize)]
struct Function {
    name: String,
    #[serde(default)]
    arguments: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Usage {
    prompt_tokens: u32,
    completion_tokens: u32,
}

fn read(completion: Completion) -> Result<ModelReply> {
    let empty = || Error::new(ErrorKind::Unavailable, "asking the model: the answer is empty");
    let choice = completion.choices.into_iter().next().ok_or_else(empty)?;
    let content = choice.message.content.unwrap_or_default();
    let tool_calls = choice.message.tool_calls.unwrap_or_default().into_iter().map(|call| {
        let arguments = FromModel::received(call.function.arguments);
        ModelToolCall { id: call.id, name: call.function.name, arguments }
    });
    let usage = completion.usage.unwrap_or_default();
    let reply = ModelReply {
        text: FromModel::received(without_thoughts(&content)),
        tool_calls: tool_calls.collect(),
        cut_off: choice.finish_reason.as_deref() == Some("length"),
        tokens: TokenUse { input: usage.prompt_tokens, output: usage.completion_tokens },
    };
    if reply.text.as_str().is_empty() && reply.tool_calls.is_empty() && !reply.cut_off {
        return Err(empty());
    }
    Ok(reply)
}

/// Some models think aloud first, and not every server takes that out of the answer. Often the
/// opening tag is missing.
fn without_thoughts(text: &str) -> &str {
    match text.split_once("</think>") {
        Some((_, answer)) => answer.trim(),
        None if text.trim_start().starts_with("<think>") => "",
        None => text.trim(),
    }
}

#[cfg(test)]
mod tests;
