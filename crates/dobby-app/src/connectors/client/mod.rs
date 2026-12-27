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

/// Less than an approved action's two minutes, so that a lost answer is noticed there too.
const TIME_LIMIT: Duration = Duration::from_secs(75);
/// For a question about the connection itself.
const QUICK: Duration = Duration::from_secs(20);

/// Each part is there once its key is set.
pub struct Clients {
    composio: Option<Composio>,
    luma: Option<Luma>,
}

impl Clients {
    pub fn new(composio: Option<Composio>, luma: Option<Luma>) -> Self {
        Self { composio, luma }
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
        match (actions::toolkit(service), &self.composio, &self.luma) {
            (Some((toolkit, _)), Some(composio), _) => composio.status(toolkit).await,
            (None, _, Some(luma)) => luma.status().await,
            _ => Ok(ConnectionStatus::NotConnected),
        }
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
