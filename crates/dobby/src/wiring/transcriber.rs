use crate::config::Config;
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    ports::transcriber::{Transcriber, TranscriptionSession},
};
use std::sync::Arc;

pub fn connect(_: &Config) -> Result<Arc<dyn Transcriber>> {
    Ok(Arc::new(NotBuilt))
}

struct NotBuilt;

#[async_trait]
impl Transcriber for NotBuilt {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        Err(Error::not_built("speech to text"))
    }
}
