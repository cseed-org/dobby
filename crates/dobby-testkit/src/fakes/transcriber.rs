use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Result,
    ports::transcriber::{Transcriber, TranscriptionSession},
    transcription::Segment,
};
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct FakeTranscriber(Arc<Shared<TranscriberState>>);
fake!(FakeTranscriber, TranscriberState);

#[derive(Default)]
pub struct TranscriberState {
    /// What the next finished recording says.
    pub segments: Vec<Segment>,
    pub samples_heard: usize,
}

#[async_trait]
impl Transcriber for FakeTranscriber {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        self.0.call(|_| Ok(Box::new(FakeSession(self.clone())) as Box<dyn TranscriptionSession>))
    }
}

struct FakeSession(FakeTranscriber);

#[async_trait]
impl TranscriptionSession for FakeSession {
    async fn push(&mut self, samples: &[i16]) -> Result<()> {
        self.0.0.call(|state| {
            state.samples_heard += samples.len();
            Ok(())
        })
    }

    async fn finish(self: Box<Self>) -> Result<Vec<Segment>> {
        self.0.0.call(|state| Ok(std::mem::take(&mut state.segments)))
    }
}
