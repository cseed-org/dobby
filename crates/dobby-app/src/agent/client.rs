//! The club's model endpoint, which speaks OpenAI's chat completions.

use crate::http::Http;
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, ExposeSecret, Result, SecretString,
    ports::model::{
        Model, ModelMessage, ModelReply, ModelRequest, ModelToolCall, OutputFormat, TokenUse,
    },
    redaction::{FromModel, RedactedText},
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
/// What thoughts may take, in tokens, on top of the answer.
const ROOM_TO_THINK: u32 = 8192;
const MAX_ANSWER_BYTES: u64 = 10 * 1024 * 1024;

/// Whether the model thinks before it answers. Dobby's questions are short, and thinking makes people
/// wait.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Thinking {
    /// Tell the server to switch it off, in vLLM's way.
    #[default]
    Off,
    /// It thinks, so leave room for that. For servers that can't switch it off.
    On,
    /// It never does. For servers that refuse the switch as unknown.
    Never,
}

pub struct ModelClient {
    http: Http,
    url: Url,
    name: String,
    key: SecretString,
    thinking: Thinking,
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
        thinking: Thinking,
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
        Ok(Self { http, url, name: name.to_owned(), key, thinking, pause: Pause::default() })
    }

    /// For `doctor`: whether the model thinks aloud, or gets cut off while it does, although the
    /// setting says that it doesn't.
    pub async fn thinks_unasked(&self) -> Result<bool> {
        let question = ModelRequest {
            messages: vec![ModelMessage::User(RedactedText::fixed("Answer with the word pong."))],
            output: OutputFormat::Text,
            max_tokens: 200,
        };
        let completion = self.ask(&question).await?;
        if completion.choices.is_empty() {
            // No answer says nothing about thinking.
            return Err(Error::new(ErrorKind::Unavailable, CONTEXT));
        }
        let thinks = |choice: &Choice| {
            let Answer { content, reasoning, reasoning_content, .. } = &choice.message;
            let has_tag = content.as_deref().is_some_and(|text| text.contains("think>"));
            let is_given = |text: &Option<String>| text.as_deref().is_some_and(|it| !it.is_empty());
            has_tag || is_given(reasoning) || is_given(reasoning_content) || choice.is_cut_off()
        };
        Ok(self.thinking != Thinking::On && completion.choices.iter().any(thinks))
    }

    /// Only what happens before an answer arrives counts as a failure of the endpoint. Otherwise one
    /// person could switch the model off for everyone with questions that it can't answer.
    async fn ask(&self, request: &ModelRequest) -> Result<Completion> {
        let body = self
            .http
            .request(Method::POST, self.url.as_str())
            .bearer_auth(self.key.expose_secret())
            .json(&body(&self.name, self.thinking, request));
        let waiting = Waiting(Some(&self.pause));
        let answer = Http::bytes(CONTEXT, body, MAX_ANSWER_BYTES).await;
        waiting.end(answer.as_ref().err().map(Error::kind));
        serde_json::from_slice(&answer.map_err(as_a_question)?)
            .map_err(|error| Error::new(ErrorKind::Unavailable, CONTEXT).caused_by(error))
    }
}

#[async_trait]
impl Model for ModelClient {
    fn ready(&self) -> Result<()> {
        self.pause.check()
    }

    /// Tries once. A job is tried again by its runner, and a person can ask again.
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        self.pause.check()?;
        let started = Instant::now();
        let reply = read(self.ask(request).await?, self.thinking);
        let TokenUse { input, output } = reply.tokens;
        let seconds = started.elapsed().as_secs();
        tracing::info!(input, output, seconds, cut_off = reply.cut_off, "the model answered");
        Ok(reply)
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

    /// `failure` is how the connection or the server failed, if it did.
    fn note(&self, failure: Option<ErrorKind>) {
        let mut failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match failure {
            // `Unsure` is a failure after the server took the question.
            Some(
                ErrorKind::Unavailable
                | ErrorKind::Timeout
                | ErrorKind::RateLimited
                | ErrorKind::Unsure,
            ) => {
                failures.in_a_row += 1;
                if failures.in_a_row >= FAILURES {
                    failures.until = Some(Instant::now() + PAUSE);
                }
            }
            _ => *failures = Failures::default(),
        }
    }
}

/// A request without an answer yet. Whoever asked may stop waiting before the client's own limit and
/// drop it. That counts as a timeout: otherwise an endpoint that hangs would never be left alone.
struct Waiting<'a>(Option<&'a Pause>);

impl Waiting<'_> {
    fn end(mut self, failure: Option<ErrorKind>) {
        if let Some(pause) = self.0.take() {
            pause.note(failure);
        }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Some(pause) = self.0.take() {
            pause.note(Some(ErrorKind::Timeout));
        }
    }
}

fn body(name: &str, thinking: Thinking, request: &ModelRequest) -> Value {
    let room = if thinking == Thinking::On { ROOM_TO_THINK } else { 0 };
    let messages: Vec<_> = request.messages.iter().map(message).collect();
    let mut body = json!({
        "model": name,
        "messages": messages,
        "max_tokens": request.max_tokens.saturating_add(room),
    });
    if thinking == Thinking::Off {
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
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
            body["tool_choice"] = json!("required");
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

impl Choice {
    fn is_cut_off(&self) -> bool {
        self.finish_reason.as_deref() == Some("length")
    }
}

#[derive(Deserialize)]
struct Answer {
    content: Option<String>,
    tool_calls: Option<Vec<Call>>,
    /// Where servers put thoughts that they took out of the answer.
    reasoning: Option<String>,
    reasoning_content: Option<String>,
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

/// An empty answer is an answer too. As an error it would look as if the model were away, and a job
/// would wait for it to come back.
fn read(completion: Completion, thinking: Thinking) -> ModelReply {
    let Some(choice) = completion.choices.into_iter().next() else {
        return ModelReply::default();
    };
    let cut_off = choice.is_cut_off();
    let content = choice.message.content.unwrap_or_default();
    let is_thought = cut_off && thinking == Thinking::On && !content.contains("</think>");
    let content = if is_thought { "" } else { without_thoughts(&content) };
    let tool_calls = choice.message.tool_calls.unwrap_or_default().into_iter().map(|call| {
        let arguments = FromModel::received(call.function.arguments);
        ModelToolCall { id: call.id, name: call.function.name, arguments }
    });
    let usage = completion.usage.unwrap_or_default();
    ModelReply {
        text: FromModel::received(content),
        tool_calls: tool_calls.collect(),
        cut_off,
        tokens: TokenUse { input: usage.prompt_tokens, output: usage.completion_tokens },
    }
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
