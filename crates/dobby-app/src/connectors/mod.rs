//! The Composio and Luma clients, and the features that use them.

pub mod actions;
mod answer;
pub mod client;
pub mod documents;
pub mod health;
mod posts;

use crate::{App, Feature};
use dobby_core::{
    ErrorKind, Result,
    ports::connectors::{ConnectorCall, Service},
};
use serde_json::Value;

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(posts::Posts), Box::new(documents::Documents)]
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
        // These are about the request, and the service did its part.
        let worked = match &result {
            Ok(_) => true,
            Err(error) => matches!(
                error.kind(),
                ErrorKind::InvalidInput | ErrorKind::NotFound | ErrorKind::Conflict
            ),
        };
        let counted = self.services.store.connector_health().count(service, worked, self.now());
        if let Err(error) = counted.await {
            tracing::warn!(%error, "a call to a service was not counted");
        }
        result
    }
}
