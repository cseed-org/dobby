use super::{Shared, fake};
use async_trait::async_trait;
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
    /// Answers in order. A call without one fails as not connected.
    pub answers: VecDeque<Value>,
    pub statuses: HashMap<Service, ConnectionStatus>,
    pub calls: Vec<ConnectorCall>,
}

#[async_trait]
impl Connectors for FakeConnectors {
    async fn call(&self, call: &ConnectorCall) -> Result<Value> {
        self.0.call(|state| {
            state.calls.push(call.clone());
            let answer = state.answers.pop_front();
            answer.ok_or(Error::new(ErrorKind::NotConfigured, "calling a connector"))
        })
    }

    async fn status(&self, service: Service) -> Result<ConnectionStatus> {
        self.0.call(|state| {
            Ok(state.statuses.get(&service).copied().unwrap_or(ConnectionStatus::NotConnected))
        })
    }
}
