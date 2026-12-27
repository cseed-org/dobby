use crate::config::Config;
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    ports::connectors::{ConnectionStatus, ConnectorCall, Connectors, Service},
};
use serde_json::Value;
use std::sync::Arc;

pub fn connect(_: &Config) -> Result<Arc<dyn Connectors>> {
    Ok(Arc::new(NotBuilt))
}

struct NotBuilt;

const CONNECTORS: Error = Error::not_built("the connectors");

#[async_trait]
impl Connectors for NotBuilt {
    async fn call(&self, _: &ConnectorCall) -> Result<Value> {
        Err(CONNECTORS)
    }
    async fn status(&self, _: Service) -> Result<ConnectionStatus> {
        Err(CONNECTORS)
    }
}
