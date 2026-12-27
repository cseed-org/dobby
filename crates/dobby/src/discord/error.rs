//! What a failed request to Discord means. The library's own errors quote Discord's answer, so only
//! numbers leave this file.

use dobby_core::{Error, ErrorKind, Result};
use serde::de::DeserializeOwned;
use std::time::Duration;
use twilight_http::{
    Error as HttpError, Response,
    api_error::ApiError,
    error::ErrorType,
    response::{DeserializeBodyError, marker::ListBody},
};

/// For one request, with waiting for Discord's rate limit and reading the answer. The library waits
/// for the limit as often as it takes, so this also ends that.
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// Discord's own codes.
const CLOSED_DMS: u64 = 50_007;
const NO_SHARED_SERVER: u64 = 50_278;

type Answer<T> = std::result::Result<Response<T>, HttpError>;

/// Sends a request, and does not read the answer.
pub async fn send<T>(
    context: &'static str,
    request: impl IntoFuture<Output = Answer<T>>,
) -> Result<()> {
    let work = async { request.await.map(drop).map_err(|error| failed(context, &error)) };
    limited(context, work).await
}

/// Sends a request and reads what it answers.
pub async fn one<T: DeserializeOwned + Unpin>(
    context: &'static str,
    request: impl IntoFuture<Output = Answer<T>>,
) -> Result<T> {
    let work = async {
        let response = request.await.map_err(|error| failed(context, &error))?;
        response.model().await.map_err(|error| unreadable(context, error))
    };
    limited(context, work).await
}

/// Sends a request and reads the list it answers.
pub async fn list<T: DeserializeOwned + Unpin>(
    context: &'static str,
    request: impl IntoFuture<Output = Answer<ListBody<T>>>,
) -> Result<Vec<T>> {
    let work = async {
        let response = request.await.map_err(|error| failed(context, &error))?;
        response.models().await.map_err(|error| unreadable(context, error))
    };
    limited(context, work).await
}

async fn limited<T>(context: &'static str, work: impl Future<Output = Result<T>>) -> Result<T> {
    let ended = tokio::time::timeout(TIME_LIMIT, work).await;
    ended.unwrap_or_else(|_| Err(Error::new(ErrorKind::Timeout, context)))
}

/// Discord did what it was asked, so this is not a kind without an effect.
fn unreadable(context: &'static str, error: DeserializeBodyError) -> Error {
    Error::new(ErrorKind::Unavailable, context).caused_by(error)
}

fn failed(context: &'static str, error: &HttpError) -> Error {
    let kind = match error.kind() {
        ErrorType::Response { status, error, .. } => {
            let code = match error {
                ApiError::General(error) => error.code,
                _ => 0,
            };
            let shown = if code == 0 { status.get().into() } else { code };
            let shown = i64::try_from(shown).unwrap_or_default();
            return Error::new(kind(status.get(), code), context).code(shown);
        }
        // The token was refused before, so the library sends nothing any more.
        ErrorType::Unauthorized => ErrorKind::NotConfigured,
        ErrorType::BuildingRequest
        | ErrorType::CreatingHeader { .. }
        | ErrorType::Json
        | ErrorType::Validation => ErrorKind::InvalidInput,
        ErrorType::RequestTimedOut => ErrorKind::Timeout,
        _ => ErrorKind::Unavailable,
    };
    Error::new(kind, context)
}

/// After a 4xx, Discord did nothing.
fn kind(status: u16, code: u64) -> ErrorKind {
    match (status, code) {
        (400..=499, CLOSED_DMS | NO_SHARED_SERVER) => ErrorKind::Unreachable,
        (401, _) => ErrorKind::NotConfigured,
        (403, _) => ErrorKind::NotAllowed,
        (404, _) => ErrorKind::NotFound,
        (429, _) => ErrorKind::RateLimited,
        (400..=499, _) => ErrorKind::InvalidInput,
        _ => ErrorKind::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_refusal_counts_as_having_had_no_effect() {
        for (status, code, expected) in [
            (403, 50_007, ErrorKind::Unreachable),
            (400, 50_278, ErrorKind::Unreachable),
            (403, 50_001, ErrorKind::NotAllowed),
            (404, 10_008, ErrorKind::NotFound),
            (401, 0, ErrorKind::NotConfigured),
            (429, 0, ErrorKind::RateLimited),
            (400, 50_035, ErrorKind::InvalidInput),
        ] {
            assert_eq!(kind(status, code), expected);
            assert!(expected.had_no_effect());
        }
        for status in [500, 502, 503] {
            assert!(!kind(status, 0).had_no_effect());
        }
    }
}
