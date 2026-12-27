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
    /// What is finished already while the recording goes on.
    pub finished: Vec<Segment>,
    pub starts: usize,
}

#[async_trait]
impl Transcriber for FakeTranscriber {
    async fn start(&self) -> Result<Box<dyn TranscriptionSession>> {
        self.0.call(|state| {
            state.starts += 1;
            Ok(Box::new(FakeSession(self.clone())) as Box<dyn TranscriptionSession>)
        })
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

    async fn heard(&mut self) -> Result<Vec<Segment>> {
        Ok(self.0.edit(|state| std::mem::take(&mut state.finished)))
    }

    async fn finish(self: Box<Self>) -> Result<Vec<Segment>> {
        self.0.0.call(|state| Ok(std::mem::take(&mut state.segments)))
    }
}
