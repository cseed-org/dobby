//! Chooses the real implementation of every port. A lane replaces its `NotBuilt` here.

use async_trait::async_trait;
use dobby_app::{App, Registry, Services, features};
use dobby_core::{
    Error, Result,
    clock::Clock,
    ids::UserId,
    output::Message,
    ports::{
        Connectors, Dashboard, Discord, Model, Transcriber,
        connectors::{ConnectionStatus, ConnectorCall, Service},
        dashboard::{Event, EventDetails, FieldChange, NewNote, NewRequest, Officer, Request},
        discord::{Destination, Member, MessageRef},
        model::{ModelReply, ModelRequest},
        transcriber::TranscriptionSession,
    },
    redaction::{Finding, PrivateKind, Redactor},
    visibility::VisibleChannels,
};
use dobby_store::Store;
use jiff::civil::Date;
use serde_json::Value;
use std::sync::Arc;

pub fn app(store: Store, clock: Arc<dyn Clock>) -> Result<App> {
    let services = Services {
        store,
        clock,
        redactor: Arc::new(NotBuilt),
        discord: Arc::new(NotBuilt),
        model: Arc::new(NotBuilt),
        dashboard: Arc::new(NotBuilt),
        connectors: Arc::new(NotBuilt),
        transcriber: Arc::new(NotBuilt),
    };
    Ok(App { services, registry: Registry::new(&features::all())? })
}

/// Stands in for a port whose lane has not landed: every call says so.
struct NotBuilt;

const DISCORD: Error = Error::not_built("the Discord connection");
const DASHBOARD: Error = Error::not_built("the dashboard connection");
const CONNECTORS: Error = Error::not_built("the connectors");

impl Redactor for NotBuilt {
    /// Hides everything.
    fn find(&self, text: &str) -> Vec<Finding> {
        vec![Finding { range: 0..text.len(), kind: PrivateKind::Name }]
    }
}

#[async_trait]
impl Discord for NotBuilt {
    async fn send(&self, _: Destination, _: &Message) -> Result<MessageRef> {
        Err(DISCORD)
    }
    async fn edit(&self, _: MessageRef, _: &Message) -> Result<()> {
        Err(DISCORD)
    }
    async fn member(&self, _: UserId) -> Result<Option<Member>> {
        Err(DISCORD)
    }
    async fn visible_channels(&self, _: UserId) -> Result<VisibleChannels> {
        Err(DISCORD)
    }
}

#[async_trait]
impl Model for NotBuilt {
    async fn complete(&self, _: &ModelRequest) -> Result<ModelReply> {
        Err(Error::not_built("the model connection"))
    }
}

#[async_trait]
impl Dashboard for NotBuilt {
    async fn officers(&self) -> Result<Vec<Officer>> {
        Err(DASHBOARD)
    }
    async fn events(&self, _: UserId, _: Date, _: Date) -> Result<Vec<Event>> {
        Err(DASHBOARD)
    }
    async fn event(&self, _: UserId, _: &str) -> Result<Option<EventDetails>> {
        Err(DASHBOARD)
    }
    async fn add_note(&self, _: UserId, _: &NewNote) -> Result<()> {
        Err(DASHBOARD)
    }
    async fn change_field(&self, _: UserId, _: &FieldChange) -> Result<()> {
        Err(DASHBOARD)
    }
    async fn submit_request(&self, _: UserId, _: &NewRequest) -> Result<Request> {
        Err(DASHBOARD)
    }
    async fn requests(&self, _: UserId) -> Result<Vec<Request>> {
        Err(DASHBOARD)
    }
}

#[async_trait]
impl Connectors for NotBuilt {
    async fn call(&self, _: &ConnectorCall) -> Result<Value> {
        Err(CONNECTORS)
    }
    async fn status(&self, _: Service) -> Result<ConnectionStatus> {
        Err(CONNECTORS)
    }
}

#[async_trait]
impl Transcriber for NotBuilt {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        Err(Error::not_built("speech to text"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_app::clock::SystemClock;
    use dobby_core::redaction::RedactionScope;

    #[tokio::test]
    async fn every_registered_feature_fits_together() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        let app = app(store, Arc::new(SystemClock)).unwrap();
        let error = app.services.discord.member(UserId::new(1)).await.unwrap_err();
        assert_eq!(error.user_text(), "Dobby can't do that yet.");

        let mut scope = RedactionScope::new(1);
        let sent = scope.redact(&*app.services.redactor, "private words", &[]).unwrap();
        assert_eq!(sent.as_str(), "[[name:00000001:1]]", "without a redactor, nothing is sent");
    }
}
