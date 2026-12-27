//! The Composio and Luma clients, and the features that use them.

pub mod actions;
pub mod client;
pub mod health;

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
    vec![Box::new(health::Health)]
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
