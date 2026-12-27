//! The real [`Connectors`]: Composio for everything but Luma, which has an API of its own.

mod composio;
mod luma;

pub use composio::Composio;
pub use luma::Luma;

use super::actions::{self, Effect};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, ExposeSecret, Result, SecretString,
    ports::connectors::{ConnectionStatus, ConnectorCall, Connectors, Service},
};
use reqwest::{Url, header::HeaderValue};
use serde_json::Value;
use std::time::Duration;
use tokio::{sync::Mutex, time::Instant};

/// Less than an approved action's two minutes, so that a lost answer is noticed there too.
const TIME_LIMIT: Duration = Duration::from_secs(75);
/// For a question about the connection itself.
const QUICK: Duration = Duration::from_secs(20);
/// For a status, which someone is looking at a page for.
const STATUS_LIMIT: Duration = Duration::from_secs(5);
/// However often the page is loaded, each service is asked at most this often.
const STATUS_AGE: Duration = Duration::from_secs(60);

/// Each part is there once its key is set.
pub struct Clients {
    composio: Option<Composio>,
    luma: Option<Luma>,
    /// The last answers, in the order of [`Service::ALL`]. Each has its own lock, so that a second
    /// question waits for the first one's answer and a slow service holds up only itself.
    statuses: [Mutex<Option<(Instant, KnownStatus)>>; Service::ALL.len()],
}

type KnownStatus = std::result::Result<ConnectionStatus, ErrorKind>;

impl Clients {
    pub fn new(composio: Option<Composio>, luma: Option<Luma>) -> Self {
        Self { composio, luma, statuses: std::array::from_fn(|_| Mutex::new(None)) }
    }

    async fn ask_status(&self, service: Service) -> Result<ConnectionStatus> {
        match (actions::toolkit(service), &self.composio, &self.luma) {
            (Some((toolkit, _)), Some(composio), _) => composio.status(toolkit).await,
            (None, _, Some(luma)) => luma.status().await,
            _ => Ok(ConnectionStatus::NotConnected),
        }
    }
}

#[async_trait]
impl Connectors for Clients {
    async fn call(&self, call: &ConnectorCall) -> Result<Value> {
        let unlisted = Error::new(ErrorKind::NotFound, "running an action that is not on the list");
        let effect = actions::effect(call.service, call.action).ok_or(unlisted)?;
        match (actions::toolkit(call.service), &self.composio, &self.luma) {
            (Some(toolkit), Some(composio), _) => composio.call(call, toolkit, effect).await,
            (None, _, Some(luma)) => luma.call(call, effect).await,
            _ => Err(not_connected("running a connector's action")),
        }
    }

    async fn status(&self, service: Service) -> Result<ConnectionStatus> {
        const CONTEXT: &str = "asking for a connection's status";
        let place = Service::ALL.iter().position(|one| *one == service);
        let known = place.and_then(|place| self.statuses.get(place));
        let mut known = known.ok_or(Error::internal(CONTEXT))?.lock().await;
        if let Some((asked_at, status)) = *known
            && asked_at.elapsed() < STATUS_AGE
        {
            return status.map_err(|kind| Error::new(kind, CONTEXT));
        }
        let status = tokio::time::timeout(STATUS_LIMIT, self.ask_status(service)).await;
        let status = status.unwrap_or(Err(Error::new(ErrorKind::Timeout, CONTEXT)));
        *known = Some((Instant::now(), status.as_ref().copied().map_err(Error::kind)));
        status
    }
}

fn not_connected(context: &'static str) -> Error {
    Error::new(ErrorKind::NotConfigured, context)
        .told("Dobby isn't connected to that service. Ask an admin to connect it.")
}

fn expired(context: &'static str) -> Error {
    Error::new(ErrorKind::NotConfigured, context)
        .told("Dobby's sign-in to that service has expired. Ask an admin to connect it again.")
}

/// Whether the service refuses Dobby's key.
fn is_refused(error: &Error) -> bool {
    matches!(error.kind(), ErrorKind::NotConfigured | ErrorKind::NotAllowed)
}

/// A key as a header's value, which `Debug` hides.
fn secret_header(key: &SecretString) -> Result<HeaderValue> {
    let mut value = HeaderValue::from_str(key.expose_secret()).map_err(|error| {
        Error::new(ErrorKind::NotConfigured, "reading a connector's key").caused_by(error)
    })?;
    value.set_sensitive(true);
    Ok(value)
}

fn address(base: &str, path: &str, query: &[(&str, &str)]) -> Result<Url> {
    let mut url =
        Url::parse(&format!("{}{path}", base.trim_end_matches('/'))).map_err(|error| {
            Error::new(ErrorKind::NotConfigured, "reading a connector's address").caused_by(error)
        })?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url)
}

/// For a failure before a change was even asked for: it certainly did not happen.
fn nothing_changed(effect: Effect, error: Error) -> Error {
    if effect == Effect::Reads || error.kind().had_no_effect() {
        return error;
    }
    error
        .with_kind(ErrorKind::RateLimited)
        .told("Dobby can't reach that service now, so nothing was changed. Try again later.")
}
