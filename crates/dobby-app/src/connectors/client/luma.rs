use super::{QUICK, TIME_LIMIT, address, expired, is_refused, secret_header};
use crate::{
    connectors::actions::Effect,
    http::{Http, private_address},
};
use dobby_core::{
    ErrorKind, Result, SecretString,
    ports::connectors::{ConnectionStatus, ConnectorCall},
};
use reqwest::{Method, header::HeaderValue};
use serde_json::Value;

const ADDRESS: &str = "https://public-api.luma.com";
const CONTEXT: &str = "asking Luma";

/// Luma's API, with a key of the club's calendar.
pub struct Luma {
    http: Http,
    address: String,
    key: HeaderValue,
}

impl Luma {
    /// `address` replaces Luma's own, for tests.
    pub fn new(key: &SecretString, address: Option<&str>) -> Result<Self> {
        let address = address.unwrap_or(ADDRESS);
        private_address("reading Luma's address", address)?;
        Ok(Self {
            http: Http::new(TIME_LIMIT)?,
            address: address.to_owned(),
            key: secret_header(key)?,
        })
    }

    pub(super) async fn status(&self) -> Result<ConnectionStatus> {
        let url = address(&self.address, "/v1/api-keys/get-self", &[])?;
        let request = self
            .http
            .request(Method::GET, url.as_str())
            .timeout(QUICK)
            .header("x-luma-api-key", self.key.clone());
        match Http::json::<Value>(CONTEXT, request).await {
            Ok(_) => Ok(ConnectionStatus::Connected),
            // Luma refuses the key: someone has to make a new one.
            Err(error) if is_refused(&error) => Ok(ConnectionStatus::Expired),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn call(&self, call: &ConnectorCall, effect: Effect) -> Result<Value> {
        let request = match effect {
            Effect::Reads => {
                let fields = call.arguments.as_object().into_iter().flatten();
                let query: Vec<(&str, String)> = fields
                    .map(|(name, value)| {
                        let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                        (name.as_str(), value)
                    })
                    .collect();
                let query: Vec<_> = query.iter().map(|(name, value)| (*name, &**value)).collect();
                let url = address(&self.address, call.action, &query)?;
                self.http.request(Method::GET, url.as_str())
            }
            Effect::Changes => {
                let url = address(&self.address, call.action, &[])?;
                self.http.request(Method::POST, url.as_str()).json(&call.arguments)
            }
        };
        let request = request.header("x-luma-api-key", self.key.clone());
        Http::json(CONTEXT, request).await.map_err(|error| {
            // Not 403: Luma also answers that for one event of someone else's.
            if error.kind() == ErrorKind::NotConfigured { expired(CONTEXT) } else { error }
        })
    }
}
