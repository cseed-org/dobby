use crate::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::fmt;

/// Outside accounts the club connected: Composio, and Luma.
#[async_trait]
pub trait Connectors: Send + Sync {
    /// Runs one action. Never retried inside when it writes: a post whose answer got lost is
    /// `ErrorKind::Timeout`.
    async fn call(&self, call: &ConnectorCall) -> Result<Value>;

    async fn status(&self, service: Service) -> Result<ConnectionStatus>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Service {
    Notion,
    GoogleDrive,
    Instagram,
    LinkedIn,
    Luma,
}

/// `Debug` hides the arguments.
#[derive(Clone, PartialEq)]
pub struct ConnectorCall {
    pub service: Service,
    /// The service's action, always a constant in the code.
    pub action: &'static str,
    pub arguments: Value,
}

impl fmt::Debug for ConnectorCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectorCall")
            .field("service", &self.service)
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connected,
    /// Someone has to sign in again.
    Expired,
    NotConnected,
}
