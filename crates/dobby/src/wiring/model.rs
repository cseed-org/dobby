use crate::config::Config;
use async_trait::async_trait;
use dobby_app::agent::ModelClient;
use dobby_core::{
    Error, ErrorKind, Result,
    ports::model::{Model, ModelReply, ModelRequest},
};
use std::sync::Arc;

/// Without its address, its name or a key for this very provider, Dobby runs and says that the model
/// isn't set up.
pub fn connect(config: &Config) -> Result<Arc<dyn Model>> {
    let provider = config.model.provider;
    let key = config.secrets.model_key(provider);
    let (Some(url), Some(name), Some(key)) = (config.model.address(), &config.model.name, key)
    else {
        return Ok(Arc::new(NotSetUp));
    };
    let (thinking, limit) = (config.model.thinking, ModelClient::TIME_LIMIT);
    Ok(Arc::new(ModelClient::new(provider, url, name, key.clone(), thinking, limit)?))
}

struct NotSetUp;

#[async_trait]
impl Model for NotSetUp {
    fn ready(&self) -> Result<()> {
        Err(Error::new(ErrorKind::NotConfigured, "asking the model"))
    }

    async fn complete(&self, _: &ModelRequest) -> Result<ModelReply> {
        self.ready()?;
        Ok(ModelReply::default())
    }
}
