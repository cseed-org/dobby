//! The HTTP client that every lane's client is built on, so that all of them agree on what a failure
//! means: above all, whether a write certainly did nothing.

use dobby_core::{Error, ErrorKind, Result};
use reqwest::{Method, RequestBuilder, Response, StatusCode, redirect::Policy};
use serde::de::DeserializeOwned;
use std::time::Duration;

const CONNECT: Duration = Duration::from_secs(10);
/// The model's endpoint sends the client on every few minutes until the answer is ready.
const MAX_REDIRECTS: usize = 20;
const MAX_JSON_BYTES: u64 = 10 * 1024 * 1024;

/// Checks certificates against the system's roots. Never retries.
#[derive(Clone, Debug)]
pub struct Http(reqwest::Client);

impl Http {
    /// `time_limit` is for a whole request, with its redirects.
    pub fn new(time_limit: Duration) -> Result<Self> {
        // 303 means "fetch the result over there", with GET, so nothing happens twice. Every other
        // redirect would send the request again or drop its body, so it is an error. The next
        // address must be on the same site: the request carries a secret.
        let redirects = Policy::custom(|attempt| {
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
        let bytes = Self::bytes(context, request, MAX_JSON_BYTES).await?;
        // Whatever was asked for has happened by now, so this is not a kind without an effect.
        serde_json::from_slice(&bytes)
            .map_err(|error| Error::new(ErrorKind::Unavailable, context).caused_by(error))
    }

    /// Sends it and reads at most `limit` bytes.
    pub async fn bytes(
        context: &'static str,
        request: RequestBuilder,
        limit: u64,
    ) -> Result<Vec<u8>> {
        let failed = |error: reqwest::Error| {
            let kind = if error.is_timeout() { ErrorKind::Timeout } else { ErrorKind::Unavailable };
            Error::new(kind, context).caused_by(error)
        };
        let mut response = request.send().await.map_err(failed)?;
        check(context, &response)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() as u64 > limit {
                return Err(Error::internal(context));
            }
        }
        Ok(bytes)
    }
}

/// A 4xx answer means that the service refused and did nothing. After any other failure a write may
/// have happened.
fn check(context: &'static str, response: &Response) -> Result<()> {
    let status = response.status();
    let kind = match status.as_u16() {
        200..=299 => return Ok(()),
        // Dobby's own key or token was refused.
        401 => ErrorKind::NotConfigured,
        403 => ErrorKind::NotAllowed,
        404 | 410 => ErrorKind::NotFound,
        408 | 504 => ErrorKind::Timeout,
        409 | 412 => ErrorKind::Conflict,
        429 => ErrorKind::RateLimited,
        400..=499 => ErrorKind::InvalidInput,
        _ => ErrorKind::Unavailable,
    };
    Err(Error::new(kind, context).code(status.as_u16().into()))
}
