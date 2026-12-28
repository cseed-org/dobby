//! The HTTP client that every lane's client is built on, so that all of them agree on what a failure
//! means: above all, whether a write certainly did nothing.

use dobby_core::{Error, ErrorKind, Result};
use jiff::{Timestamp, fmt::rfc2822};
use reqwest::{
    Method, Request, RequestBuilder, Response, StatusCode, Url,
    header::{CONTENT_RANGE, DATE, RANGE, RETRY_AFTER},
    redirect::Policy,
};
use serde::de::DeserializeOwned;
use std::{cell::Cell, fmt, net::IpAddr, time::Duration};

const CONNECT: Duration = Duration::from_secs(10);
/// The model's endpoint sends the client on every few minutes until the answer is ready.
const MAX_REDIRECTS: usize = 20;
const MAX_JSON_BYTES: u64 = 10 * 1024 * 1024;
const MAX_REDIRECTS_OF_A_FILE: usize = 5;
/// A download may take hours, but something has to come.
const QUIET: Duration = Duration::from_secs(60);

tokio::task_local! {
    /// Whether the service answered this request with a 303, so it took what was sent.
    static ACCEPTED: Cell<bool>;
}

/// The address of a service that gets a secret with every request. Over a network, that needs HTTPS.
/// Every client asks this first, and `doctor` too, so that both refuse the same addresses.
pub fn private_address(context: &'static str, address: &str) -> Result<Url> {
    let refuse = || Error::new(ErrorKind::NotConfigured, context);
    let url = Url::parse(address).map_err(|error| refuse().caused_by(error))?;
    let is_private = match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => url.host_str().is_some_and(is_this_machine),
        _ => false,
    };
    if is_private { Ok(url) } else { Err(refuse()) }
}

/// As a URL writes the host: an IPv6 address in brackets.
pub fn is_this_machine(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|address| address.is_loopback())
}

/// Checks certificates against the system's roots. Never retries.
#[derive(Clone, Debug)]
pub struct Http(reqwest::Client);

impl Http {
    /// Follows no redirect: each is an error. `time_limit` is for a whole request.
    pub fn new(time_limit: Duration) -> Result<Self> {
        Self::build(time_limit, Policy::none())
    }

    /// For a service that answers a slow request with a 303 to its result, as the model's does.
    /// `time_limit` includes the redirects.
    pub fn following_results(time_limit: Duration) -> Result<Self> {
        // 303 means "fetch the result over there", with GET, so nothing happens twice. Every other
        // redirect would send the request again or drop its body, so it is an error. The next
        // address must be on the same site: the request carries a secret.
        let redirects = Policy::custom(|attempt| {
            // Noted here as well as in `check`: after this, the next answer may never come.
            note_accepted(attempt.status());
            let same_site = attempt
                .previous()
                .last()
                .is_some_and(|from| from.origin() == attempt.url().origin());
            let is_result = attempt.status() == StatusCode::SEE_OTHER;
            if is_result && same_site && attempt.previous().len() <= MAX_REDIRECTS {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        Self::build(time_limit, redirects)
    }

    fn build(time_limit: Duration, redirects: Policy) -> Result<Self> {
        reqwest::Client::builder()
            .connect_timeout(CONNECT)
            .timeout(time_limit)
            .redirect(redirects)
            .user_agent("dobby")
            .build()
            .map(Self)
            .map_err(|error| Error::internal("starting the HTTP client").caused_by(error))
    }

    /// Add headers and a body, then pass it to [`json`](Self::json) or [`bytes`](Self::bytes).
    pub fn request(&self, method: Method, url: &str) -> RequestBuilder {
        self.0.request(method, url)
    }

    /// Sends it and reads a JSON answer. `context` says what Dobby was doing, for the log.
    pub async fn json<T: DeserializeOwned>(
        context: &'static str,
        request: RequestBuilder,
    ) -> Result<T> {
        // Whatever was asked for has happened by now, so this is not a kind without an effect.
        let read = |bytes: Vec<u8>| {
            serde_json::from_slice(&bytes)
                .map_err(|error| Error::new(ErrorKind::Unavailable, context).caused_by(error))
        };
        Self::send(context, request, MAX_JSON_BYTES, read).await
    }

    /// Sends it and reads at most `limit` bytes.
    pub async fn bytes(
        context: &'static str,
        request: RequestBuilder,
        limit: u64,
    ) -> Result<Vec<u8>> {
        Self::send(context, request, limit, Ok).await
    }

    /// Sends it and reads at most `limit` bytes of any answer, whatever its status, for a client
    /// that has to look at the service's own error. Turn a refusal into an error with
    /// [`Reply::kind`].
    pub async fn reply(
        context: &'static str,
        request: RequestBuilder,
        limit: u64,
    ) -> Result<Reply> {
        let (client, request) = request.build_split();
        let request = request.map_err(|error| failed(context, error))?;
        let work = async {
            let response = client.execute(request).await.map_err(|error| failed(context, error))?;
            let status = response.status();
            let wait = response.headers().get(RETRY_AFTER).and_then(|wait| wait.to_str().ok());
            let retry_after = wait.and_then(|wait| wait.parse().ok()).map(Duration::from_secs);
            let should_retry = response.headers().get("x-should-retry");
            let should_retry = should_retry.and_then(|it| it.to_str().ok()?.parse().ok());
            let date = response.headers().get(DATE).and_then(|date| date.to_str().ok());
            let date = date.and_then(|date| rfc2822::parse(date).ok()).map(|date| date.timestamp());
            let body = body(context, response, limit).await?;
            let accepted = ACCEPTED.with(Cell::get);
            Ok(Reply { status, accepted, retry_after, should_retry, date, body })
        };
        ACCEPTED.scope(Cell::new(false), work).await
    }

    async fn send<T>(
        context: &'static str,
        request: RequestBuilder,
        limit: u64,
        read: impl FnOnce(Vec<u8>) -> Result<T>,
    ) -> Result<T> {
        let (client, request) = request.build_split();
        let request = request.map_err(|error| failed(context, error))?;
        let is_write = !matches!(*request.method(), Method::GET | Method::HEAD);
        let work = async {
            let result = fetch(context, &client, request, limit).await.and_then(read);
            // Once a write was accepted, no later failure means that it didn't happen, and trying
            // again would do it twice.
            if is_write && ACCEPTED.with(Cell::get) {
                result.map_err(|error| error.with_kind(ErrorKind::Unsure))
            } else {
                result
            }
        };
        ACCEPTED.scope(Cell::new(false), work).await
    }
}

/// For big public files with a known checksum. It follows redirects to any HTTPS address, as GitHub's
/// downloads need, so it takes no headers: nothing secret can go with it.
#[derive(Clone, Debug)]
pub struct Downloads(reqwest::Client);

impl Downloads {
    pub fn new() -> Result<Self> {
        let redirects = Policy::custom(|attempt| {
            let next = attempt.url();
            let is_safe = next.scheme() == "https" || next.host_str().is_some_and(is_this_machine);
            if is_safe && attempt.previous().len() <= MAX_REDIRECTS_OF_A_FILE {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        reqwest::Client::builder()
            .connect_timeout(CONNECT)
            .read_timeout(QUIET)
            .redirect(redirects)
            .user_agent("dobby")
            .build()
            .map(Self)
            .map_err(|error| Error::internal("starting the HTTP client").caused_by(error))
    }

    /// Asks for the file from this byte on. The server may send all of it: see
    /// [`starts_at`](Download::starts_at).
    pub async fn open(&self, context: &'static str, url: &str, from: u64) -> Result<Download> {
        let mut request = self.0.get(url);
        if from > 0 {
            request = request.header(RANGE, format!("bytes={from}-"));
        }
        let response = request.send().await.map_err(|error| failed(context, error))?;
        check(context, &response)?;
        let starts_at = if response.status() == StatusCode::PARTIAL_CONTENT {
            first_byte(&response).ok_or(Error::new(ErrorKind::Unavailable, context))?
        } else {
            0
        };
        Ok(Download { context, response, starts_at })
    }
}

/// From a header such as `bytes 500-999/1000`.
fn first_byte(response: &Response) -> Option<u64> {
    let range = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    range.strip_prefix("bytes ")?.split_once('-')?.0.parse().ok()
}

pub struct Download {
    context: &'static str,
    response: Response,
    /// Of the file's bytes, the first that comes.
    pub starts_at: u64,
}

impl Download {
    /// The next bytes. `None` at the end.
    pub async fn chunk(&mut self) -> Result<Option<impl AsRef<[u8]> + use<>>> {
        self.response.chunk().await.map_err(|error| failed(self.context, error))
    }
}

/// `Debug` hides the body.
pub struct Reply {
    pub status: StatusCode,
    /// Whether the service first took the request with a 303, so that this is about its result.
    pub accepted: bool,
    /// How long the service asks to wait, if it says so in seconds.
    pub retry_after: Option<Duration>,
    /// Whether another try can help, if it says so, as OpenAI and Anthropic do.
    pub should_retry: Option<bool>,
    /// What time it was for the service, to the second.
    pub date: Option<Timestamp>,
    pub body: Vec<u8>,
}

impl Reply {
    /// What went wrong, as for the other methods. `None` for a success.
    pub fn kind(&self) -> Option<ErrorKind> {
        kind(self.status)
    }
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").field("status", &self.status).finish_non_exhaustive()
    }
}

fn note_accepted(status: StatusCode) {
    if status == StatusCode::SEE_OTHER {
        // Outside `Http::send` there is nobody to tell: a request sent some other way must not panic.
        let _ = ACCEPTED.try_with(|accepted| accepted.set(true));
    }
}

fn failed(context: &'static str, error: reqwest::Error) -> Error {
    let kind = if error.is_timeout() { ErrorKind::Timeout } else { ErrorKind::Unavailable };
    Error::new(kind, context).caused_by(error)
}

async fn fetch(
    context: &'static str,
    client: &reqwest::Client,
    request: Request,
    limit: u64,
) -> Result<Vec<u8>> {
    let response = client.execute(request).await.map_err(|error| failed(context, error))?;
    check(context, &response)?;
    body(context, response, limit).await
}

async fn body(context: &'static str, mut response: Response, limit: u64) -> Result<Vec<u8>> {
    let failed = |error| failed(context, error);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > limit {
            return Err(Error::internal(context));
        }
    }
    Ok(bytes)
}

fn check(context: &'static str, response: &Response) -> Result<()> {
    let status = response.status();
    note_accepted(status);
    let error = |kind| Err(Error::new(kind, context).code(status.as_u16().into()));
    kind(status).map_or(Ok(()), error)
}

/// A 4xx answer means that the service refused and did nothing. After any other failure a write may
/// have happened.
fn kind(status: StatusCode) -> Option<ErrorKind> {
    Some(match status.as_u16() {
        200..=299 => return None,
        // Dobby's own key or token was refused.
        401 => ErrorKind::NotConfigured,
        403 => ErrorKind::NotAllowed,
        404 | 410 => ErrorKind::NotFound,
        408 | 504 => ErrorKind::Timeout,
        409 | 412 => ErrorKind::Conflict,
        429 => ErrorKind::RateLimited,
        400..=499 => ErrorKind::InvalidInput,
        _ => ErrorKind::Unavailable,
    })
}
