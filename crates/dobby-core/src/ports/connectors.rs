use crate::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::fmt;

/// Outside accounts the club connected: Composio, and Luma.
#[async_trait]
pub trait Connectors: Send + Sync {
    /// Runs one action from the list in `dobby_app::connectors::actions`; any other is
    /// `ErrorKind::NotFound`. Never tried twice. A write whose answer got lost, or that the service
    /// says failed, ends as a kind that may have had an effect.
    async fn call(&self, call: &ConnectorCall) -> Result<Value>;

    async fn status(&self, service: Service) -> Result<ConnectionStatus>;
}

/// Each is connected by itself, also Drive and Docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Service {
    Notion,
    GoogleDrive,
    GoogleDocs,
    Instagram,
    LinkedIn,
    Luma,
}

impl Service {
    pub const ALL: [Self; 6] = [
        Self::Notion,
        Self::GoogleDrive,
        Self::GoogleDocs,
        Self::Instagram,
        Self::LinkedIn,
        Self::Luma,
    ];

    /// As people write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Notion => "Notion",
            Self::GoogleDrive => "Google Drive",
            Self::GoogleDocs => "Google Docs",
            Self::Instagram => "Instagram",
            Self::LinkedIn => "LinkedIn",
            Self::Luma => "Luma",
        }
    }

    /// In the database.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Notion => "notion",
            Self::GoogleDrive => "google_drive",
            Self::GoogleDocs => "google_docs",
            Self::Instagram => "instagram",
            Self::LinkedIn => "linkedin",
            Self::Luma => "luma",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|service| service.as_str() == text)
    }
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
