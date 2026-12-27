//! The Composio and Luma clients, and the features that use them.

pub mod actions;
mod answer;
pub mod client;
pub mod documents;
pub mod health;
mod luma;
mod posts;
pub mod relay;

use crate::{App, Feature};
use dobby_core::{
    Result,
    ids::ChannelId,
    ports::connectors::{ConnectorCall, Service},
};
use dobby_store::Setting;
use serde_json::Value;

/// Where the Instagram DM relay opens its threads. Unset: the relay is off.
pub const INSTAGRAM_RELAY_CHANNEL: Setting<ChannelId> = Setting::new("instagram_relay_channel");

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![
        Box::new(posts::Posts),
        Box::new(documents::Documents),
        Box::new(luma::Luma),
        Box::new(relay::Relay),
        Box::new(health::Health),
    ]
}

impl App {
    /// Runs one of the [`actions`] and counts how it went, for [`health`]. Features call services
    /// only through this.
    pub async fn call_service(
        &self,
        service: Service,
        action: &'static str,
        arguments: Value,
    ) -> Result<Value> {
        let call = ConnectorCall { service, action, arguments };
        let result = self.services.connectors.call(&call).await;
        if actions::effect(service, action).is_none() {
            return result;
        }
        // Every call without a result is a failure. Composio often doesn't tell whether the request
        // or the service was at fault, so the count doesn't claim to know.
        let health = self.services.store.connector_health();
        let counted = health.count(service, result.is_ok(), self.now());
        if let Err(error) = counted.await {
            tracing::warn!(%error, "a call to a service was not counted");
        }
        result
    }
}

/// One address, and nothing that could be read as two.
fn is_email(text: &str) -> bool {
    let Some((name, host)) = text.split_once('@') else { return false };
    let plain = |part: &str, others: &str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || others.contains(c))
    };
    text.len() <= 254 && plain(name, "._%+-'") && plain(host, ".-") && host.contains('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_email_address_is_one_plain_address() {
        assert!(is_email("ada.l+club@mail.example.org"));
        for bad in ["", "ada", "ada@example", "@example.org", "a@b@example.org", "a, b@example.org"]
        {
            assert!(!is_email(bad), "{bad}");
        }
    }
}
