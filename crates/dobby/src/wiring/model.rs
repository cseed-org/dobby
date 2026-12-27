use crate::config::Config;
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    ports::model::{Model, ModelReply, ModelRequest},
};
use std::sync::Arc;

pub fn connect(_: &Config) -> Result<Arc<dyn Model>> {
    Ok(Arc::new(NotBuilt))
}

struct NotBuilt;

#[async_trait]
impl Model for NotBuilt {
    async fn complete(&self, _: &ModelRequest) -> Result<ModelReply> {
        Err(Error::not_built("the model connection"))
    }
}
