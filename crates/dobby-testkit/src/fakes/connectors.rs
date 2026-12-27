use super::{Shared, fake};
use async_trait::async_trait;
use dobby_app::connectors::actions;
use dobby_core::{
    Error, ErrorKind, Result,
    ports::connectors::{ConnectionStatus, ConnectorCall, Connectors, Service},
};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
pub struct FakeConnectors(Shared<ConnectorsState>);
fake!(FakeConnectors, ConnectorsState);

#[derive(Default)]
pub struct ConnectorsState {
    /// Answers in order. After them, answers get lost: `ErrorKind::Timeout`.
    pub answers: VecDeque<Value>,
    pub statuses: HashMap<Service, ConnectionStatus>,
    pub calls: Vec<ConnectorCall>,
}

#[async_trait]
impl Connectors for FakeConnectors {
    async fn call(&self, call: &ConnectorCall) -> Result<Value> {
        self.0.call(|state| {
            let failed = |kind| Error::new(kind, "calling a connector");
            if actions::effect(call.service, call.action).is_none() {
                return Err(failed(ErrorKind::NotFound));
            }
            if state.statuses.get(&call.service) != Some(&ConnectionStatus::Connected) {
                return Err(failed(ErrorKind::NotConfigured));
            }
            state.calls.push(call.clone());
            state.answers.pop_front().ok_or(failed(ErrorKind::Timeout))
        })
    }

    async fn status(&self, service: Service) -> Result<ConnectionStatus> {
        self.0.call(|state| {
            Ok(state.statuses.get(&service).copied().unwrap_or(ConnectionStatus::NotConnected))
        })
    }
}
