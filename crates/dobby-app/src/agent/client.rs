//! The language model, at the one provider that the settings name. Dobby never goes to another by
//! itself: that would send the club's words to a company nobody chose.

mod chat_completions;
mod messages;
mod responses;
mod spelling;
mod trouble;
mod waking;

use crate::http::{Http, Reply, private_address};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, ExposeSecret, Result, SecretString,
    ports::model::{Model, ModelMessage, ModelReply, ModelRequest, OutputFormat, TokenUse},
    redaction::RedactedText,
};
use reqwest::{Method, RequestBuilder, Url};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    sync::{Mutex, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

pub use trouble::Trouble;
pub use waking::Waking;

const CONTEXT: &str = "asking the model";
/// After this many failures in a row, nobody waits for the model for a while.
const FAILURES: u32 = 3;
const PAUSE: Duration = Duration::from_secs(60);
/// What thoughts may take, in tokens, on top of the answer.
const ROOM_TO_THINK: u32 = 8192;
/// The same at OpenAI and Anthropic when nobody told the model to think little. What OpenAI advises to
/// begin with: <https://developers.openai.com/api/docs/guides/reasoning>. An answer that is cut off is
/// paid for too.
const ROOM_TO_THINK_FREELY: u32 = 25_000;
const MAX_ANSWER_BYTES: u64 = 10 * 1024 * 1024;

/// Who runs the model, and so which API it speaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Any server with OpenAI's chat completions, such as the club's on Modal.
    #[default]
    Compatible,
    /// OpenAI itself, through its Responses API: the newest models take no tools in chat completions.
    OpenAi,
    /// Anthropic's own Messages API, not the layer that imitates OpenAI's.
    Anthropic,
}

impl Provider {
    /// Fixed, so that nobody can send a key for one of them to a wrong address. `None` for a server
    /// that the settings have to name.
    pub const fn address(self) -> Option<&'static str> {
        match self {
            Self::Compatible => None,
            Self::OpenAi => Some("https://api.openai.com/v1"),
            Self::Anthropic => Some("https://api.anthropic.com/v1"),
        }
    }

    pub const fn setting(self) -> &'static str {
        match self {
            Self::Compatible => "compatible",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }

    /// Each provider has a key file of its own, so that no change of the settings can send the key of
    /// one to another. This is the variable that names the file.
    pub const fn key_variable(self) -> &'static str {
        match self {
            Self::Compatible => "MODEL_API_KEY_FILE",
            Self::OpenAi => "OPENAI_API_KEY_FILE",
            Self::Anthropic => "ANTHROPIC_API_KEY_FILE",
        }
    }

    /// The file's name in the data folder's `secrets`.
    pub const fn key_file(self) -> &'static str {
        match self {
            Self::Compatible => "model-api-key",
            Self::OpenAi => "openai-api-key",
            Self::Anthropic => "anthropic-api-key",
        }
    }

    /// What proves who asks, by header. Expose it only where it is sent.
    pub fn headers(self, key: &SecretString) -> Vec<(&'static str, SecretString)> {
        match self {
            Self::Compatible | Self::OpenAi => {
                let bearer = format!("Bearer {}", key.expose_secret());
                vec![("authorization", bearer.into())]
            }
            Self::Anthropic => {
                vec![("x-api-key", key.clone()), ("anthropic-version", messages::VERSION.into())]
            }
        }
    }

    const fn path(self) -> &'static str {
        match self {
            Self::Compatible => "chat/completions",
            Self::OpenAi => "responses",
            Self::Anthropic => "messages",
        }
    }
}

/// Whether the model thinks before it answers. Dobby's questions are short, and thinking makes people
/// wait. The models of OpenAI and Anthropic nearly all think, so there it is about how much.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Thinking {
    /// Tell the server to switch it off, in vLLM's way. OpenAI and Anthropic: think little.
    #[default]
    Off,
    /// It thinks, so leave room for that. For servers that can't switch it off. OpenAI and
    /// Anthropic: as much as the model does by itself.
    On,
    /// It never does. For servers and models that refuse the switch as unknown.
    Never,
}

impl Thinking {
    /// At OpenAI and Anthropic, where nearly every model thinks.
    const fn room(self) -> u32 {
        match self {
            Self::Off => ROOM_TO_THINK,
            Self::On | Self::Never => ROOM_TO_THINK_FREELY,
        }
    }
}

pub struct ModelClient {
    http: Http,
    provider: Provider,
    url: Url,
    name: String,
    key: SecretString,
    thinking: Thinking,
    pause: Pause,
    waking: Waking,
}

impl ModelClient {
    /// Enough for an endpoint that starts from cold. On Modal, a Web Function answers slow requests
    /// with a redirect every 150 seconds, and a Server with a 503 until it is ready. Both count
    /// towards it.
    pub const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);

    /// `base_url` ends before `/chat/completions`, or what the provider has instead. The key travels
    /// with every request, so the address needs HTTPS unless it is on this machine.
    pub fn new(
        provider: Provider,
        base_url: &str,
        name: &str,
        key: SecretString,
        thinking: Thinking,
        time_limit: Duration,
    ) -> Result<Self> {
        let url = format!("{}/{}", base_url.trim_end_matches('/'), provider.path());
        let url = private_address("reading the model's address", &url)?;
        let http = match provider {
            Provider::Compatible => Http::following_results(time_limit)?,
            Provider::OpenAi | Provider::Anthropic => Http::new(time_limit)?,
        };
        let (name, pause) = (name.to_owned(), Pause::default());
        let waking = Waking::new(Waking::AGAIN, time_limit);
        Ok(Self { http, provider, url, name, key, thinking, pause, waking })
    }

    /// For `doctor`: whether the model thinks aloud, or gets cut off while it does, although the
    /// setting says that it doesn't. OpenAI and Anthropic keep thoughts apart from the answer, and
    /// they always get room, so there is nothing to find out.
    pub async fn thinks_unasked(&self) -> Result<bool> {
        if self.provider != Provider::Compatible || self.thinking == Thinking::On {
            return Ok(false);
        }
        let question = ModelRequest {
            messages: vec![ModelMessage::User(RedactedText::fixed("Answer with the word pong."))],
            output: OutputFormat::Text,
            max_tokens: 200,
        };
        let completion: chat_completions::Completion = parse(&self.ask(&question).await?)?;
        completion.thinks().ok_or(Error::new(ErrorKind::Unavailable, CONTEXT))
    }

    /// Only what happens before an answer arrives counts as a failure of the endpoint. Otherwise one
    /// person could switch the model off for everyone with questions that it can't answer.
    async fn ask(&self, request: &ModelRequest) -> Result<Vec<u8>> {
        let (name, thinking) = (&*self.name, self.thinking);
        let body = match self.provider {
            Provider::Compatible => chat_completions::body(name, thinking, request),
            Provider::OpenAi => responses::body(name, thinking, request),
            Provider::Anthropic => messages::body(name, thinking, request),
        };
        let send = || {
            let post = self.http.request(Method::POST, self.url.as_str()).json(&body);
            let headers = self.provider.headers(&self.key);
            headers
                .iter()
                .fold(post, |post, (name, value)| post.header(*name, value.expose_secret()))
        };
        let waiting = Waiting(Some(self));
        let answer = match self.provider {
            Provider::Compatible => {
                let ask = |left| Http::reply(CONTEXT, send().timeout(left), MAX_ANSWER_BYTES);
                self.waking.ask(ask).await.and_then(answered)
            }
            Provider::OpenAi | Provider::Anthropic => patiently(send).await,
        };
        waiting.end(answer.as_ref().err().map(Error::kind));
        answer.map_err(as_a_question)
    }
}

fn answered(reply: Reply) -> Result<Vec<u8>> {
    let Some(kind) = reply.kind() else { return Ok(reply.body) };
    // The endpoint took the question and lost it, whatever it says about the result.
    let kind = if reply.accepted { ErrorKind::Unavailable } else { kind };
    Err(Error::new(kind, CONTEXT).code(reply.status.as_u16().into()))
}

/// Asks again after a short wait if the provider was too busy to take the question. That is safe: a
/// question changes nothing, and one that was turned away costs nothing.
async fn patiently(send: impl Fn() -> RequestBuilder) -> Result<Vec<u8>> {
    let mut tries = 0;
    loop {
        let reply = Http::reply(CONTEXT, send(), MAX_ANSWER_BYTES).await?;
        let Some(kind) = reply.kind() else { return Ok(reply.body) };
        tries += 1;
        let trouble = Trouble::in_reply(&reply);
        match trouble::wait(trouble, &reply, tries) {
            Some(wait) => tokio::time::sleep(wait).await,
            None => {
                let error = trouble.map_or(Error::new(kind, CONTEXT), Trouble::error);
                return Err(error.code(reply.status.as_u16().into()));
            }
        }
    }
}

fn parse<T: DeserializeOwned>(answer: &[u8]) -> Result<T> {
    serde_json::from_slice(answer)
        .map_err(|error| Error::new(ErrorKind::Unavailable, CONTEXT).caused_by(error))
}

#[async_trait]
impl Model for ModelClient {
    fn ready(&self) -> Result<()> {
        self.pause.check()
    }

    fn is_waking(&self) -> bool {
        self.waking.goes_on()
    }

    /// A failed question isn't tried again here, unless the provider was only too busy for it. A job is
    /// tried again by its runner, and a person can ask again.
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        self.pause.check()?;
        let started = Instant::now();
        let answer = self.ask(request).await?;
        let mut reply = match self.provider {
            Provider::Compatible => chat_completions::read(parse(&answer)?, self.thinking),
            Provider::OpenAi => responses::read(parse(&answer)?)?,
            Provider::Anthropic => messages::read(parse(&answer)?),
        };
        spelling::correct(&mut reply, &request.output);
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
/// Nothing counts while the endpoint is waking up, until its time for that is over.
struct Waiting<'a>(Option<&'a ModelClient>);

impl Waiting<'_> {
    fn end(mut self, failure: Option<ErrorKind>) {
        self.note(failure);
    }

    fn note(&mut self, failure: Option<ErrorKind>) {
        if let Some(client) = self.0.take()
            && (failure.is_none() || !client.waking.goes_on())
        {
            client.pause.note(failure);
        }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.note(Some(ErrorKind::Timeout));
    }
}

#[cfg(test)]
mod tests;
