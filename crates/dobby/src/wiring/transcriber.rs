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
        Err(Error::not_built("speech to text").told(
            "Dobby can't turn speech into text yet, so it can't record a meeting. Take notes by hand.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn without_speech_to_text_the_recorder_says_why_it_does_not_start() {
        let Err(error) = NotBuilt.start().await else { panic!("there is none yet") };
        assert!(error.user_text().contains("can't record a meeting"), "{}", error.user_text());
    }
}
