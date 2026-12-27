use super::{
    QUICK, TIME_LIMIT, address, expired, is_refused, not_connected, nothing_changed, secret_header,
};
use crate::{
    connectors::actions::Effect,
    http::{Http, private_address},
};
use dobby_core::{
    Error, ErrorKind, Result, SecretString,
    ports::connectors::{ConnectionStatus, ConnectorCall},
};
use reqwest::{Method, header::HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};

const ADDRESS: &str = "https://backend.composio.dev/api/v3.1";
/// The Composio user that owns the club's connections.
pub const USER: &str = "dobby";
/// Far more than one user has accounts at one service.
const MAX_PAGES: usize = 10;

/// Composio's REST API, version 3.1.
pub struct Composio {
    http: Http,
    address: String,
    key: HeaderValue,
}

#[derive(Deserialize)]
struct Accounts {
    items: Vec<Account>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Account {
    id: String,
    status: String,
    #[serde(default)]
    is_disabled: bool,
    toolkit: Toolkit,
    #[serde(default)]
    auth_config: AuthConfig,
}

#[derive(Deserialize)]
struct Toolkit {
    slug: String,
}

#[derive(Default, Deserialize)]
struct AuthConfig {
    #[serde(default)]
    is_disabled: bool,
}

#[derive(Deserialize)]
struct Execution {
    successful: bool,
    #[serde(default)]
    data: Value,
    log_id: Option<String>,
}

/// What Dobby can use of a service's accounts.
enum Usable {
    Account(String),
    Expired,
    Nothing,
}

impl Composio {
    /// `address` replaces Composio's own, for tests.
    pub fn new(key: &SecretString, address: Option<&str>) -> Result<Self> {
        let address = address.unwrap_or(ADDRESS);
        private_address("reading Composio's address", address)?;
        Ok(Self {
            http: Http::new(TIME_LIMIT)?,
            address: address.to_owned(),
            key: secret_header(key)?,
        })
    }

    pub(super) async fn status(&self, toolkit: &str) -> Result<ConnectionStatus> {
        Ok(match self.usable(toolkit).await? {
            Usable::Account(_) => ConnectionStatus::Connected,
            Usable::Expired => ConnectionStatus::Expired,
            Usable::Nothing => ConnectionStatus::NotConnected,
        })
    }

    pub(super) async fn call(
        &self,
        call: &ConnectorCall,
        (toolkit, version): (&str, &str),
        effect: Effect,
    ) -> Result<Value> {
        const CONTEXT: &str = "running an action at Composio";
        // Naming the account keeps Composio from choosing another one.
        let usable = self.usable(toolkit).await;
        let account = match usable.map_err(|error| nothing_changed(effect, error))? {
            Usable::Account(id) => id,
            Usable::Expired => return Err(expired(CONTEXT)),
            Usable::Nothing => return Err(not_connected(CONTEXT)),
        };
        let url = address(&self.address, &format!("/tools/execute/{}", call.action), &[])?;
        let request = self
            .http
            .request(Method::POST, url.as_str())
            .header("x-api-key", self.key.clone())
            .json(&json!({
                "user_id": USER,
                "connected_account_id": account,
                "version": version,
                "arguments": call.arguments,
            }));
        let done: Execution = Http::json(CONTEXT, request).await.map_err(|error| {
            // Composio passes on what the service behind it did. Even a refusal, such as "too much"
            // or "too many", can come after that service made the change.
            let is_refusal = matches!(error.kind(), ErrorKind::NotConfigured | ErrorKind::NotFound);
            if effect == Effect::Reads || is_refusal {
                error
            } else {
                error.with_kind(ErrorKind::Unsure)
            }
        })?;
        if done.successful {
            return Ok(done.data);
        }
        // Composio's own text can quote the arguments, so only its log's ID is noted.
        let log_id = done.log_id.filter(|id| is_plain(id)).unwrap_or_default();
        tracing::warn!(action = call.action, log_id, "a connected service reported a failure");
        Err(match effect {
            Effect::Reads => Error::new(ErrorKind::Unavailable, CONTEXT)
                .told("That service couldn't answer. Check the request, or try again later."),
            // It does not say at which step it failed, so the change may be there.
            Effect::Changes => Error::new(ErrorKind::Unsure, CONTEXT),
        })
    }

    /// The best of the service's accounts decides, as one that works is enough.
    async fn usable(&self, toolkit: &str) -> Result<Usable> {
        const CONTEXT: &str = "asking Composio for the connections";
        let mut best = Usable::Nothing;
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![("user_ids", USER), ("toolkit_slugs", toolkit), ("limit", "100")];
            query.extend(cursor.as_deref().map(|cursor| ("cursor", cursor)));
            let url = address(&self.address, "/connected_accounts", &query)?;
            let request = self
                .http
                .request(Method::GET, url.as_str())
                .timeout(QUICK)
                .header("x-api-key", self.key.clone());
            let page: Accounts = match Http::json(CONTEXT, request).await {
                // Composio refuses the key itself. Only a new one helps.
                Err(error) if is_refused(&error) => return Ok(Usable::Expired),
                page => page?,
            };
            for account in page.items {
                if account.toolkit.slug != toolkit
                    || account.is_disabled
                    || account.auth_config.is_disabled
                {
                    continue;
                }
                match account.status.as_str() {
                    "ACTIVE" => return Ok(Usable::Account(account.id)),
                    "EXPIRED" => best = Usable::Expired,
                    _ => {}
                }
            }
            cursor = page.next_cursor.filter(|cursor| !cursor.is_empty());
            if cursor.is_none() {
                break;
            }
        }
        Ok(best)
    }
}

/// Whether it can go into the log as it is.
fn is_plain(id: &str) -> bool {
    id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}
